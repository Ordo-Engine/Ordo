-- Links that bring somebody without an account into an organization.
--
-- Not a file in migrations/: a platform refuses to start on a database holding a
-- migration it doesn't know, so numbering this would lock out the release before it.
-- `connect_platform_store` creates the table where it is missing.
CREATE TABLE member_invitations (
    id          TEXT        PRIMARY KEY,
    org_id      TEXT        NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    -- Lower case
    email       TEXT        NOT NULL,
    role        TEXT        NOT NULL,
    -- SHA-256 of the token in the link. The token itself is never stored.
    token_hash  TEXT        NOT NULL UNIQUE,
    created_at  TIMESTAMPTZ NOT NULL,
    created_by  TEXT        NOT NULL,
    expires_at  TIMESTAMPTZ NOT NULL,
    accepted_at TIMESTAMPTZ,
    accepted_by TEXT,
    revoked_at  TIMESTAMPTZ
);

CREATE UNIQUE INDEX member_invitations_open ON member_invitations (org_id, email)
    WHERE accepted_at IS NULL AND revoked_at IS NULL;
