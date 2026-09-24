-- Schema 4 (change users-and-invites): project grants, invitation grants, the reserved
-- account id of an invitation and the 2FA requirement for maintainers.

CREATE TABLE project_members (
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    project_id INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    PRIMARY KEY (user_id, project_id)
) STRICT;

CREATE INDEX project_members_project ON project_members (project_id);

CREATE TABLE invite_grants (
    token_id INTEGER NOT NULL REFERENCES tokens (id) ON DELETE CASCADE,
    project_id INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    PRIMARY KEY (token_id, project_id)
) STRICT;

CREATE INDEX invite_grants_project ON invite_grants (project_id);

-- The id the invited account gets, reserved from the users sequence when the invitation
-- is made: the enrollment QR code shown before the account exists derives from it.
ALTER TABLE tokens ADD COLUMN invite_user_id INTEGER
    CHECK ((invite_user_id IS NULL) <> (purpose = 'invite'));

ALTER TABLE meta ADD COLUMN require_2fa_maintainers INTEGER NOT NULL DEFAULT 0
    CHECK (require_2fa_maintainers IN (0, 1));
