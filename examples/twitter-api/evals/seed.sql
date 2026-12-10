-- Eval fixtures. Cases run this through `setup.command` (psql, as the
-- database owner, connection from the PG* environment variables) so they can
-- authenticate with fixed tokens instead of capturing one from signin.
--
-- Resets every eval_* user (cascading to their sessions, tweets, follows),
-- then recreates:
--   eval_alice  password alice-password-1  token 'a' x 64  owns tweet ...f001
--   eval_bob    password bob-password-1    token 'b' x 64
--   eval_alice follows eval_bob
BEGIN;

DELETE FROM users WHERE username LIKE 'eval\_%';

INSERT INTO users (id, username, password_hash, display_name) VALUES
    ('00000000-0000-4000-8000-0000000000a1', 'eval_alice', crypt('alice-password-1', gen_salt('bf', 8)), 'Alice'),
    ('00000000-0000-4000-8000-0000000000b0', 'eval_bob', crypt('bob-password-1', gen_salt('bf', 8)), 'Bob');

INSERT INTO sessions (token_hash, user_id) VALUES
    (digest(repeat('a', 64), 'sha256'), '00000000-0000-4000-8000-0000000000a1'),
    (digest(repeat('b', 64), 'sha256'), '00000000-0000-4000-8000-0000000000b0');

INSERT INTO tweets (id, author_id, body) VALUES
    ('00000000-0000-4000-8000-00000000f001', '00000000-0000-4000-8000-0000000000a1', 'first tweet');

INSERT INTO follows (follower_id, followee_id) VALUES
    ('00000000-0000-4000-8000-0000000000a1', '00000000-0000-4000-8000-0000000000b0');

COMMIT;
