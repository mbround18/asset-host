CREATE TABLE assets (
    id         uuid        PRIMARY KEY,
    tenant     text        NOT NULL,
    uploaded_by text       NOT NULL,
    format     text        NOT NULL,
    bytes      bigint      NOT NULL,
    width      integer     NOT NULL,
    height     integer     NOT NULL,
    labels     text[]      NOT NULL DEFAULT '{}',
    generated  jsonb,
    created_at timestamptz NOT NULL DEFAULT now(),
    -- When the file was found missing from storage, for instance because it expired there.
    gone_at    timestamptz
);
CREATE INDEX assets_of_a_tenant ON assets (tenant, created_at DESC, id DESC);

-- Permission to upload one file, once. Only a hash of what's in the address is kept.
CREATE TABLE tickets (
    hash        bytea       PRIMARY KEY,
    tenant      text        NOT NULL,
    uploaded_by text        NOT NULL,
    about       jsonb       NOT NULL,
    expires_at  timestamptz NOT NULL
);
