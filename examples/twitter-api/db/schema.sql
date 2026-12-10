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
    body       text NOT NULL,
    version    integer NOT NULL DEFAULT 1,
    created_at timestamptz NOT NULL DEFAULT now(),
    edited_at  timestamptz
);
-- Not only whitespace: btrim() strips spaces but not tabs or newlines.
ALTER TABLE tweets DROP CONSTRAINT IF EXISTS tweets_body_check;
ALTER TABLE tweets ADD CONSTRAINT tweets_body_check
    CHECK (char_length(body) BETWEEN 1 AND 280 AND body ~ '[^[:space:]]');
CREATE INDEX IF NOT EXISTS tweets_author_created ON tweets (author_id, created_at DESC);

CREATE TABLE IF NOT EXISTS follows (
    follower_id uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    followee_id uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    created_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (follower_id, followee_id),
    CHECK (follower_id <> followee_id)
);
CREATE INDEX IF NOT EXISTS follows_followee ON follows (followee_id);

-- Signup and signin are the only ways to create a session. They run as the
-- owner (SECURITY DEFINER) so the agent's role never needs INSERT on
-- sessions or users, nor read access to password_hash: it cannot mint a
-- token for another account or read a hash. bcrypt only uses the first 72
-- bytes, so longer passwords are rejected instead of silently truncated.
CREATE OR REPLACE FUNCTION signup(p_username text, p_password text, p_display_name text)
RETURNS TABLE (token text, expires_at timestamptz, id uuid, username text, display_name text,
               bio text, location text, website text, version integer, created_at timestamptz)
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = public, pg_temp
AS $$
#variable_conflict use_column
DECLARE
    v_token text := encode(gen_random_bytes(32), 'hex');
BEGIN
    IF octet_length(p_password) NOT BETWEEN 8 AND 72 THEN
        RAISE EXCEPTION 'password must be 8-72 bytes' USING ERRCODE = '22001';
    END IF;
    RETURN QUERY
    WITH u AS (
        INSERT INTO users (username, password_hash, display_name)
        VALUES (p_username, crypt(p_password, gen_salt('bf', 10)), p_display_name)
        RETURNING users.id, users.username, users.display_name, users.bio, users.location,
                  users.website, users.version, users.created_at
    ),
    s AS (
        INSERT INTO sessions (token_hash, user_id)
        SELECT digest(v_token, 'sha256'), u.id FROM u
        RETURNING sessions.expires_at
    )
    SELECT v_token, s.expires_at, u.id, u.username, u.display_name, u.bio, u.location,
           u.website, u.version, u.created_at
    FROM u, s;
END
$$;

-- No rows = wrong username or password (deliberately indistinguishable).
CREATE OR REPLACE FUNCTION signin(p_username text, p_password text)
RETURNS TABLE (token text, expires_at timestamptz, id uuid, username text, display_name text,
               bio text, location text, website text, version integer, created_at timestamptz)
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = public, pg_temp
AS $$
#variable_conflict use_column
DECLARE
    v_token text := encode(gen_random_bytes(32), 'hex');
BEGIN
    IF octet_length(p_password) > 72 THEN
        RETURN;
    END IF;
    RETURN QUERY
    WITH u AS (
        SELECT users.id, users.username, users.display_name, users.bio, users.location,
               users.website, users.version, users.created_at
        FROM users
        WHERE lower(users.username) = lower(p_username)
          AND users.password_hash = crypt(p_password, users.password_hash)
    ),
    s AS (
        INSERT INTO sessions (token_hash, user_id)
        SELECT digest(v_token, 'sha256'), u.id FROM u
        RETURNING sessions.expires_at
    )
    SELECT v_token, s.expires_at, u.id, u.username, u.display_name, u.bio, u.location,
           u.website, u.version, u.created_at
    FROM u, s;
END
$$;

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
-- creation or deletion outside signup(), no session creation outside
-- signup()/signin(), no reading or changing password hashes.
REVOKE ALL ON users, sessions, tweets, follows FROM twitter_app;
REVOKE ALL ON FUNCTION signup(text, text, text), signin(text, text) FROM PUBLIC;
GRANT USAGE ON SCHEMA public TO twitter_app;
GRANT EXECUTE ON FUNCTION signup(text, text, text), signin(text, text) TO twitter_app;
GRANT SELECT (id, username, display_name, bio, location, website, version, created_at, updated_at)
    ON users TO twitter_app;
GRANT UPDATE (display_name, bio, location, website, version, updated_at) ON users TO twitter_app;
GRANT SELECT ON sessions TO twitter_app;
GRANT SELECT, INSERT, DELETE ON tweets TO twitter_app;
GRANT UPDATE (body, version, edited_at) ON tweets TO twitter_app;
GRANT SELECT, INSERT, DELETE ON follows TO twitter_app;
