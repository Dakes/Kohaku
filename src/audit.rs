//! The audit log: ids only, recorded in the caller's transaction (audit-log; change
//! foundation D19). No parameter takes a string.

use rusqlite::{Transaction, params};

use crate::auth::Role;

/// Who acted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Actor {
    Cli,
    /// A signed-in account, or one using a token of its own (a reset link).
    User {
        id: i64,
        role: Role,
    },
}

impl Actor {
    fn columns(self) -> (&'static str, Option<i64>) {
        match self {
            Actor::Cli => ("cli", None),
            Actor::User { id, role } => (role.as_str(), Some(id)),
        }
    }
}

/// What happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    InstanceRestore,
    UserUnlock,
    UserResetLink,
    UserPasswordChange,
    UserPasswordReset,
    UserTotpEnable,
    UserTotpDisable,
    UserRecoveryCodes,
    UserSessionsEnd,
    ProjectCreate,
    ProjectUpdate,
    ProjectDelete,
    UserCreate,
    UserSetup,
    UserTotpReset,
    UserGrants,
    UserDisable,
    UserEnable,
    InviteCreate,
    InviteRevoke,
    InviteAccept,
    InstanceRequire2fa,
    InstanceRekey,
    ReportApprove,
    ReportReject,
    ReportStatus,
    ReportEdit,
    ReportKind,
    ReportDelete,
    NoteCreate,
    NoteEdit,
    NoteDelete,
    UserNotify,
    ReportEraseContact,
    ScreenshotDelete,
    ReportPriority,
}

impl Action {
    pub const ALL: &'static [Action] = &[
        Action::InstanceRestore,
        Action::UserUnlock,
        Action::UserResetLink,
        Action::UserPasswordChange,
        Action::UserPasswordReset,
        Action::UserTotpEnable,
        Action::UserTotpDisable,
        Action::UserRecoveryCodes,
        Action::UserSessionsEnd,
        Action::ProjectCreate,
        Action::ProjectUpdate,
        Action::ProjectDelete,
        Action::UserCreate,
        Action::UserSetup,
        Action::UserTotpReset,
        Action::UserGrants,
        Action::UserDisable,
        Action::UserEnable,
        Action::InviteCreate,
        Action::InviteRevoke,
        Action::InviteAccept,
        Action::InstanceRequire2fa,
        Action::InstanceRekey,
        Action::ReportApprove,
        Action::ReportReject,
        Action::ReportStatus,
        Action::ReportEdit,
        Action::ReportKind,
        Action::ReportDelete,
        Action::NoteCreate,
        Action::NoteEdit,
        Action::NoteDelete,
        Action::UserNotify,
        Action::ReportEraseContact,
        Action::ScreenshotDelete,
        Action::ReportPriority,
    ];

    pub fn identifier(self) -> &'static str {
        match self {
            Action::InstanceRestore => "instance.restore",
            Action::UserUnlock => "user.unlock",
            Action::UserResetLink => "user.reset_link",
            Action::UserPasswordChange => "user.password_change",
            Action::UserPasswordReset => "user.password_reset",
            Action::UserTotpEnable => "user.totp_enable",
            Action::UserTotpDisable => "user.totp_disable",
            Action::UserRecoveryCodes => "user.recovery_codes",
            Action::UserSessionsEnd => "user.sessions_end",
            Action::ProjectCreate => "project.create",
            Action::ProjectUpdate => "project.update",
            Action::ProjectDelete => "project.delete",
            Action::UserCreate => "user.create",
            Action::UserSetup => "user.setup",
            Action::UserTotpReset => "user.totp_reset",
            Action::UserGrants => "user.grants",
            Action::UserDisable => "user.disable",
            Action::UserEnable => "user.enable",
            Action::InviteCreate => "invite.create",
            Action::InviteRevoke => "invite.revoke",
            Action::InviteAccept => "invite.accept",
            Action::InstanceRequire2fa => "instance.require_2fa",
            Action::InstanceRekey => "instance.rekey",
            Action::ReportApprove => "report.approve",
            Action::ReportReject => "report.reject",
            Action::ReportStatus => "report.status",
            Action::ReportEdit => "report.edit",
            Action::ReportKind => "report.kind",
            Action::ReportDelete => "report.delete",
            Action::NoteCreate => "note.create",
            Action::NoteEdit => "note.edit",
            Action::NoteDelete => "note.delete",
            Action::UserNotify => "user.notify",
            Action::ReportEraseContact => "report.erase_contact",
            Action::ScreenshotDelete => "screenshot.delete",
            Action::ReportPriority => "report.priority",
        }
    }
}

/// What it happened to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// The whole instance; no id.
    Instance,
    User(i64),
    Project(i64),
    /// An invitation: its `tokens` id.
    Invite(i64),
    Report(i64),
    Note(i64),
    Screenshot(i64),
}

impl Target {
    pub const TYPES: &'static [&'static str] = &[
        "instance",
        "user",
        "project",
        "invite",
        "report",
        "note",
        "screenshot",
    ];

    fn columns(self) -> (&'static str, Option<i64>) {
        match self {
            Target::Instance => ("instance", None),
            Target::User(id) => ("user", Some(id)),
            Target::Project(id) => ("project", Some(id)),
            Target::Invite(id) => ("invite", Some(id)),
            Target::Report(id) => ("report", Some(id)),
            Target::Note(id) => ("note", Some(id)),
            Target::Screenshot(id) => ("screenshot", Some(id)),
        }
    }
}

/// Records one entry in `tx`, so it commits or rolls back with the change it records.
/// A refused entry fails the caller's transaction.
pub fn audit(
    tx: &Transaction<'_>,
    actor: Actor,
    action: Action,
    target: Target,
    now: i64,
) -> rusqlite::Result<()> {
    let (label, actor_id) = actor.columns();
    let (target_type, target_id) = target.columns();
    tx.execute(
        "INSERT INTO audit_log (actor_label, actor_id, action, target_type, target_id, time)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            label,
            actor_id,
            action.identifier(),
            target_type,
            target_id,
            now
        ],
    )
    .map(drop)
}
