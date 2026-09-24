//! The invitation mails: fixed wording plus the main-host origin, UTC times and, for the
//! invitation, its link (users-and-invites: Invitations; change users-and-invites D4,
//! D8.3). Neither names a project, an address or other user-supplied text.

use rusqlite::Transaction;

use crate::auth::mail::Text;
use crate::mail::outbox::{MailKind, Priority};
use crate::time::format_utc_minute;

/// Lifetime of an invitation link, and of the mail carrying it.
pub const INVITE_LIFETIME: i64 = 48 * 60 * 60;

/// Security mail is given up after the outbox's 24 hours.
const SECURITY_LIFETIME: i64 = 24 * 60 * 60;

pub static INVITE: MailKind = MailKind {
    name: "account_invite",
    priority: Priority::Normal,
    token: true,
    lifetime: INVITE_LIFETIME,
    give_up: Some(expire_invitation),
    sent: None,
};

pub static INVITE_ACCEPTED: MailKind = MailKind {
    name: "account_invite_accepted",
    priority: Priority::Security,
    token: false,
    lifetime: SECURITY_LIFETIME,
    give_up: None,
    sent: None,
};

/// A given-up invitation mail's link stops working: an address has at most one pending
/// invitation, the one the mail carries.
fn expire_invitation(tx: &Transaction<'_>, outbox_id: i64) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE tokens SET used_at = unixepoch()
         WHERE purpose = 'invite' AND used_at IS NULL
           AND email = (SELECT address FROM outbox WHERE id = ?1)",
        [outbox_id],
    )
    .map(drop)
}

pub fn invite(origin: &str, now: i64, link: &str) -> Text {
    Text {
        subject: "You are invited to Kohaku",
        body: format!(
            "The admin of the Kohaku bug tracker at {origin} invited you, at {}, to work\n\
             on its projects as a maintainer.\n\
             \n\
             To accept, open this link within 48 hours and choose a password. It works once:\n\
             \n\
             {link}\n\
             \n\
             If you did not expect this, ignore this mail: no account is made without you.\n",
            format_utc_minute(now)
        ),
    }
}

pub fn invite_accepted(origin: &str, now: i64) -> Text {
    Text {
        subject: "A Kohaku invitation was accepted",
        body: format!(
            "An invitation to your Kohaku instance at {origin} was accepted at {},\n\
             and a new maintainer account was made.\n\
             \n\
             See who it is on the users page: {origin}/admin/users\n\
             If you did not invite anyone recently, disable the account there at once.\n",
            format_utc_minute(now)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bodies_hold_only_fixed_text_origin_time_and_link() {
        let origin = "https://kohaku.example.org";
        let now = 1_800_000_000;
        let invitation = invite(origin, now, "https://kohaku.example.org/admin/invite/T");
        assert!(invitation.body.contains("2027-01-15 08:00 UTC"));
        assert!(
            invitation
                .body
                .contains("\n\nhttps://kohaku.example.org/admin/invite/T\n\n")
        );
        let accepted = invite_accepted(origin, now);
        assert!(
            accepted
                .body
                .contains("https://kohaku.example.org/admin/users\n")
        );
        for text in [invitation, accepted] {
            assert!(text.body.contains(origin));
            assert!(text.body.is_ascii());
            assert!(!text.subject.contains(['\r', '\n']));
        }
    }
}
