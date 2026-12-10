-- Twitter demo schema for Neon Postgres. Run once as the database owner
-- (Neon SQL Editor, or `run_sql_transaction` through the Neon MCP from your
-- editor). Re-running is safe.
--
-- The agent never runs as the owner: the adapter's Neon MCP URL pins
-- `roleName=twitter_app`, and that role can only do the DML below. The
-- constraints here are the last line of validation behind LOGIC.md.

CREATE EXTENSION IF NOT EXISTS pgcrypto; -- crypt/gen_salt (bcrypt), digest, gen_random_bytes

CREATE TABLE IF NOT EXISTS users (
    id            uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    username      text NOT NULL CHECK (username ~ '^[A-Za-z0-9_]{3,15}$'),
    password_hash text NOT NULL,
    display_name  text NOT NULL CHECK (char_length(display_name) BETWEEN 1 AND 50),
    bio           text NOT NULL DEFAULT '' CHECK (char_length(bio) <= 160),
    location      text NOT NULL DEFAULT '' CHECK (char_length(location) <= 30),
    website       text NOT NULL DEFAULT '' CHECK (char_length(website) <= 100),
    version       integer NOT NULL DEFAULT 1,
    created_at    timestamptz NOT NULL DEFAULT now(),
    updated_at    timestamptz NOT NULL DEFAULT now()
);
-- Usernames are case-insensitive: @Alice and @alice are the same account.
CREATE UNIQUE INDEX IF NOT EXISTS users_username_lower ON users (lower(username));

-- Bearer sessions. Only the SHA-256 of the token is stored; the raw token is
-- returned once, at signup/signin.
CREATE TABLE IF NOT EXISTS sessions (
    token_hash bytea PRIMARY KEY,
    user_id    uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL DEFAULT now() + interval '30 days'
);
CREATE INDEX IF NOT EXISTS sessions_user_id ON sessions (user_id);

CREATE TABLE IF NOT EXISTS tweets (
    id         uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    author_id  uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    body       text NOT NULL CHECK (char_length(body) BETWEEN 1 AND 280 AND btrim(body) <> ''),
    version    integer NOT NULL DEFAULT 1,
    created_at timestamptz NOT NULL DEFAULT now(),
    edited_at  timestamptz
);
CREATE INDEX IF NOT EXISTS tweets_author_created ON tweets (author_id, created_at DESC);

CREATE TABLE IF NOT EXISTS follows (
    follower_id uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    followee_id uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    created_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (follower_id, followee_id),
    CHECK (follower_id <> followee_id)
);
CREATE INDEX IF NOT EXISTS follows_followee ON follows (followee_id);

-- The agent's login role. Nobody needs its password: the Neon MCP server
-- connects as it on the agent's behalf.
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'twitter_app') THEN
        EXECUTE format('CREATE ROLE twitter_app LOGIN PASSWORD %L',
                       encode(gen_random_bytes(24), 'hex'));
    END IF;
END
$$;

-- Least privilege: exactly what the features need. No DDL, no account
-- deletion, no password or ownership changes.
REVOKE ALL ON users, sessions, tweets, follows FROM twitter_app;
GRANT USAGE ON SCHEMA public TO twitter_app;
GRANT SELECT, INSERT ON users TO twitter_app;
GRANT UPDATE (display_name, bio, location, website, version, updated_at) ON users TO twitter_app;
GRANT SELECT, INSERT, DELETE ON sessions TO twitter_app;
GRANT SELECT, INSERT, DELETE ON tweets TO twitter_app;
GRANT UPDATE (body, version, edited_at) ON tweets TO twitter_app;
GRANT SELECT, INSERT, DELETE ON follows TO twitter_app;
