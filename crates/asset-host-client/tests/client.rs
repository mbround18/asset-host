#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use asset_host_client::{Client, Trouble};
use asset_host_core::{About, Format, Limits};
use asset_host_testkit::{Browser, Host, field, picture};
use tempfile::TempDir;
use url::Url;

fn about(label: &str) -> About {
    About { labels: vec![label.to_owned()], generated: None }
}

/// Signs in like a person: opens the address, says yes, and lets the browser go back.
async fn signed_in(host: &Host, person: &mut Browser<'_>) -> (Client, TempDir) {
    let folder = tempfile::tempdir().unwrap();
    let client = Client::new(&host.origin, folder.path().join("asset-host")).unwrap();
    assert!(matches!(client.ready().await, Err(Trouble::SignInFirst)));
    let sign_in = client.sign_in().await.unwrap();
    let url = sign_in.url().clone();
    let waiting = tokio::spawn(sign_in.finish());
    let back = person.approve(&url).await;

    let mut wrong = back.clone();
    wrong.set_query(Some("code=x&state=y"));
    assert_eq!(host.web.get(wrong).send().await.unwrap().status(), 404, "another program can't end the wait");
    let page = host.web.get(back).send().await.unwrap().text().await.unwrap();
    assert!(page.contains("You're signed in"), "{page}");
    waiting.await.unwrap().unwrap();
    (client, folder)
}

fn file(folder: &TempDir) -> std::path::PathBuf {
    let mut files = std::fs::read_dir(folder.path().join("asset-host")).unwrap().map(|f| f.unwrap().path());
    files.find(|f| f.extension().is_some_and(|e| e == "json")).unwrap()
}

/// Makes the access token look as if it had ended.
fn age(folder: &TempDir) {
    let mut kept: serde_json::Value = serde_json::from_slice(&std::fs::read(file(folder)).unwrap()).unwrap();
    kept["ends"] = 0.into();
    std::fs::write(file(folder), kept.to_string()).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_signs_in_and_manages_their_pictures() {
    let host = Host::start().await;
    let (client, folder) = signed_in(&host, &mut host.person()).await;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(std::fs::metadata(file(&folder)).unwrap().permissions().mode() & 0o777, 0o600);
    }

    for format in Format::ALL {
        let asset = client.upload(picture(format), &about("map")).await.unwrap();
        let read = host.web.get(asset.url.clone()).send().await.unwrap();
        assert_eq!(read.headers()["content-type"], format.content_type());
        assert!(asset.url.path().ends_with(format.extension()));
        assert_eq!(asset.labels, ["map"]);
    }
    let mine = client.list(Some("map"), None, Some(2)).await.unwrap();
    assert_eq!(mine.len(), 2);
    assert_eq!(client.list(None, Some(mine[1].id), None).await.unwrap().len(), 1);
    assert_eq!(client.relabel(mine[0].id, &["token".to_owned()]).await.unwrap().labels, ["token"]);
    client.delete(mine[0].id).await.unwrap();
    assert_eq!(host.web.get(mine[0].url.clone()).send().await.unwrap().status(), 404);

    let (other, _folder) = signed_in(&host, &mut host.person()).await;
    assert!(other.list(None, None, None).await.unwrap().is_empty());
    assert!(matches!(other.delete(mine[1].id).await, Err(Trouble::Refused(_))));
}

#[tokio::test(flavor = "multi_thread")]
async fn programs_side_by_side_share_one_sign_in() {
    let host = Host::start().await;
    let (client, folder) = signed_in(&host, &mut host.person()).await;
    for _ in 0..3 {
        age(&folder);
        // Each has its own client, as separate programs have.
        let one = || Client::new(&host.origin, folder.path().join("asset-host")).unwrap();
        let (a, b, c, d) = (one(), one(), one(), one());
        let (a, b, c, d) = tokio::join!(a.ready(), b.ready(), c.ready(), d.ready());
        for outcome in [a, b, c, d] {
            outcome.unwrap();
        }
    }
    client.list(None, None, None).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_sign_in_asks_for_a_new_one() {
    let host = Host::start().await;
    let mut person = host.person();
    let (client, _folder) = signed_in(&host, &mut person).await;
    client.ready().await.unwrap();
    let (_, _, page) = person.get("/connections").await;
    let path = page.split("action=\"").find(|p| p.contains("/revoke")).unwrap().split('"').next().unwrap();
    let (status, _, body) = person.post(path, &[("csrf", &field(&page, "csrf"))]).await;
    assert!(status.is_redirection(), "{status} {body}");
    assert!(matches!(client.list(None, None, None).await, Err(Trouble::SignInFirst)));
}

#[tokio::test(flavor = "multi_thread")]
async fn what_cannot_be_uploaded_is_said_clearly() {
    let limits = Limits { bytes: 400, ..Limits::default() };
    let host = Host::start_with(limits, None).await;
    let (client, _folder) = signed_in(&host, &mut host.person()).await;
    let e = client.upload(b"-----BEGIN PRIVATE KEY-----".to_vec(), &About::default()).await.unwrap_err();
    assert!(matches!(e, Trouble::NotAPicture));
    let mut large = picture(Format::Png);
    large.resize(4_000_000, 0);
    let e = client.upload(large, &About::default()).await.unwrap_err();
    assert!(e.to_string().contains("larger than 400 bytes"), "{e}");
}

#[test]
fn tokens_only_go_to_a_private_connection() {
    let new = |url: &str| Client::new(&Url::parse(url).unwrap(), "unused".into());
    assert!(matches!(new("http://assets.example.org"), Err(Trouble::NotPrivate)));
    assert!(new("https://assets.example.org").is_ok());
    assert!(new("http://127.0.0.1:8080").is_ok());
}
