-- Sessions that began with "Sign in with Kutup":
--  * end at a fixed time ([oidc] session_hours), however active they are, so that changes at the
--    provider (groups, a disabled account) reach this app. NULL = no fixed end (passphrase sessions).
--  * keep the ID token they began with, so that signing out here can also end the provider's
--    session (it is sent back to the provider as id_token_hint).
ALTER TABLE sessions ADD COLUMN absolute_expires_at INTEGER;
ALTER TABLE sessions ADD COLUMN id_token TEXT;

-- Sessions that exist now: those of users without a local passphrase began with Kutup.
-- They stay valid for one more day.
UPDATE sessions SET absolute_expires_at = CAST(strftime('%s', 'now') AS INTEGER) + 86400
WHERE user_id IN (SELECT id FROM users WHERE password_hash = '!');
