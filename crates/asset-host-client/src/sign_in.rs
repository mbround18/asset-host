//! Signing in the way programs on a person's own computer do (RFC 8252): the browser goes to the
//! host, and comes back to a port that only this computer can reach.
// TODO(shared): 2026-12-30-native-sign-in

use std::time::Duration;

use base64::{Engine as _, prelude::BASE64_URL_SAFE_NO_PAD};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest as _, Sha256};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
    time::timeout,
};
use url::Url;
use uuid::Uuid;

use crate::{Client, Trouble, tokens::Granted};

const PROGRAM: &str = "Asset host companion";
const SCOPES: &str = "assets:read assets:write";
/// As long as the host waits for the person.
const LONGEST: Duration = Duration::from_secs(600);
const LARGEST_REQUEST: usize = 16 * 1024;

/// A sign-in that waits for the person to open [`SignIn::url`].
pub struct SignIn {
    client: Client,
    url: Url,
    listener: TcpListener,
    back: String,
    program: String,
    state: String,
    verifier: String,
}

/// 244 random bits, in letters and digits.
fn secret() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

impl Client {
    pub async fn sign_in(&self) -> Result<SignIn, Trouble> {
        #[derive(Deserialize)]
        struct Registered {
            client_id: String,
        }
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let back = format!("http://127.0.0.1:{}/signed-in", listener.local_addr()?.port());
        let program = json!({ "client_name": PROGRAM, "redirect_uris": [back], "token_endpoint_auth_method": "none" });
        let answer = self.web.post(self.at("/oauth/register")?).json(&program).send().await?;
        if !answer.status().is_success() {
            return Err(Trouble::Unreachable(format!("it answered with status {}", answer.status())));
        }
        let program = answer.json::<Registered>().await?.client_id;

        let (state, verifier) = (secret(), secret());
        let mut url = self.at("/oauth/authorize")?;
        url.query_pairs_mut().extend_pairs([
            ("response_type", "code"),
            ("client_id", &program),
            ("redirect_uri", &back),
            ("scope", SCOPES),
            ("state", &state),
            ("resource", self.at("/api")?.as_str()),
            ("code_challenge", &BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(&verifier))),
            ("code_challenge_method", "S256"),
        ]);
        Ok(SignIn { client: self.clone(), url, listener, back, program, state, verifier })
    }
}

impl SignIn {
    /// Where the person signs in, in a browser on this computer.
    pub fn url(&self) -> &Url {
        &self.url
    }

    /// Waits until the person is done, for 10 minutes at most, and keeps the tokens.
    pub async fn finish(self) -> Result<(), Trouble> {
        let wait = timeout(LONGEST, async {
            loop {
                let (mut browser, _) = self.listener.accept().await?;
                // Anything else that knocks here doesn't end the wait.
                let asked = timeout(Duration::from_secs(5), asked(&mut browser)).await.ok().flatten();
                let Some(outcome) = asked.and_then(|to| self.outcome(&to)) else {
                    reply(&mut browser, "404 Not Found", "There is nothing here.").await;
                    continue;
                };
                let outcome = match outcome {
                    Ok(code) => self.exchange(&code).await,
                    Err(e) => Err(e),
                };
                let text = match &outcome {
                    Ok(()) => "You're signed in. You can close this page.",
                    Err(_) => "Signing in didn't work. Go back to where you started, and try again.",
                };
                reply(&mut browser, "200 OK", text).await;
                return outcome;
            }
        });
        wait.await.map_err(|_| Trouble::NotSignedIn("nobody signed in within 10 minutes".to_owned()))?
    }

    /// What the browser brings back. `None` if it isn't about this sign-in.
    fn outcome(&self, to: &str) -> Option<Result<String, Trouble>> {
        let to = Url::parse(&self.back).ok()?.join(to).ok()?;
        let value = |name| to.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned());
        if to.path() != "/signed-in" || value("state")? != self.state {
            return None;
        }
        let from = value("iss").and_then(|i| Url::parse(&i).ok());
        if from.map(|f| f.origin()) != Some(self.client.origin.origin()) {
            return Some(Err(Trouble::NotSignedIn("the answer came from another host".to_owned())));
        }
        Some(value("code").ok_or_else(|| {
            Trouble::NotSignedIn(match value("error").as_deref() {
                Some("access_denied") => "it was declined in the browser".to_owned(),
                _ => "the host refused".to_owned(),
            })
        }))
    }

    async fn exchange(&self, code: &str) -> Result<(), Trouble> {
        let client = &self.client;
        let api = client.at("/api")?;
        let form = [
            ("grant_type", "authorization_code"),
            ("client_id", &self.program),
            ("redirect_uri", &self.back),
            ("code", code),
            ("code_verifier", &self.verifier),
            ("resource", api.as_str()),
        ];
        let answer = client.web.post(client.at("/oauth/token")?).form(&form).send().await?;
        if !answer.status().is_success() {
            return Err(Trouble::NotSignedIn("the host refused".to_owned()));
        }
        let tokens = answer.json::<Granted>().await?.to(self.program.clone());
        client.kept.keep(&tokens).await?;
        Ok(())
    }
}

/// The address in the first line of an HTTP request.
async fn asked(browser: &mut TcpStream) -> Option<String> {
    let mut request = Vec::new();
    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
        if request.len() > LARGEST_REQUEST || browser.read_buf(&mut request).await.ok()? == 0 {
            return None;
        }
    }
    let line = std::str::from_utf8(request.split(|b| *b == b'\r').next()?).ok()?;
    let mut words = line.split(' ');
    (words.next()? == "GET").then_some(())?;
    words.next().map(ToOwned::to_owned)
}

async fn reply(browser: &mut TcpStream, status: &str, text: &str) {
    let answer = format!(
        "HTTP/1.1 {status}\r\ncontent-type: text/plain; charset=utf-8\r\ncontent-length: {}\r\n\
         referrer-policy: no-referrer\r\ncache-control: no-store\r\nconnection: close\r\n\r\n{text}",
        text.len()
    );
    // The person sees the outcome in the program too, so a closed browser doesn't matter.
    if let Err(e) = browser.write_all(answer.as_bytes()).await {
        tracing::debug!(error = %e, "the browser left early");
    }
}
