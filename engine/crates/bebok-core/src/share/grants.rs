//! In-memory share grants: invite links and the guests who redeemed them.
//!
//! Nothing is persisted. An engine restart drops every invite and guest.
//! Lock order is always `invites` before `guests` before `leases` to avoid
//! deadlocks; `pending_joins` is never held together with another lock.
//!
//! Besides invites and guests the registry holds the host-approval queue
//! (`pending_joins`, [`ShareRegistry::ask_join`]) and the guest turn leases
//! ([`Lease`]). Revoking or expiring a guest cancels its leases; the server
//! side watches each lease's token and releases the session turn.

use std::collections::HashMap;
use std::sync::{Mutex, RwLock};
use std::time::Instant;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::ShareError;

/// Longest nickname accepted from a guest, in characters.
pub const MAX_NICK_CHARS: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Viewer,
    Collaborator,
}

/// A share link. `token` is the secret that goes into the URL; it is 64 hex
/// characters. Not `Debug`/`Serialize` on purpose, so the token is not logged
/// or returned by accident.
#[derive(Clone)]
pub struct Invite {
    pub id: String,
    pub token: String,
    pub session_id: String,
    pub directory: String,
    pub role: Role,
    pub expires_at: DateTime<Utc>,
    pub max_guests: u32,
    pub require_approval: bool,
}

/// A guest who redeemed an invite. `token` authenticates later requests.
/// `role` starts as the invite's role and may be changed by the host.
#[derive(Clone)]
pub struct Guest {
    pub id: String,
    pub nick: String,
    pub token: String,
    pub invite_id: String,
    pub joined_at: DateTime<Utc>,
    pub role: Role,
}

/// A guest waiting for the host to approve a `require_approval` invite.
pub struct JoinRequest {
    pub id: String,
    pub nick: String,
    pub invite_id: String,
    pub session_id: String,
    pub directory: String,
    pub created_at: DateTime<Utc>,
    tx: oneshot::Sender<bool>,
}

/// Public view of a pending [`JoinRequest`] (no channel).
#[derive(Debug, Clone, Serialize)]
pub struct JoinRequestView {
    pub id: String,
    pub nick: String,
    pub invite_id: String,
    pub session_id: String,
    pub directory: String,
    pub created_at: DateTime<Utc>,
}

/// Where a decided join request belonged (for the `share.join.resolved` event).
#[derive(Debug, Clone)]
pub struct DecidedJoin {
    pub session_id: String,
    pub directory: String,
    /// False when the waiting guest had already gone (timeout / disconnect).
    pub delivered: bool,
}

/// A guest's claim on the host session's turn slot. The guest's own LLM
/// produces the turn; the host only stores the transcript.
#[derive(Clone)]
pub struct Lease {
    pub id: String,
    pub session_id: String,
    pub guest_id: String,
    pub nick: String,
    /// Cancelled on guest abort, host abort, revoke or idle timeout.
    pub cancel: CancellationToken,
    /// Index of the working assistant message, once the first chunk arrived.
    pub assistant_idx: Option<usize>,
    pub last_activity: Instant,
}

#[derive(Default)]
pub struct ShareRegistry {
    invites: RwLock<HashMap<String, Invite>>,
    guests: RwLock<HashMap<String, Guest>>,
    leases: RwLock<HashMap<String, Lease>>,
    pending_joins: Mutex<HashMap<String, JoinRequest>>,
}

impl ShareRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Create an invite for `session_id`. `max_guests` is clamped to at least 1.
    pub fn create_invite(
        &self,
        session_id: &str,
        directory: &str,
        role: Role,
        expires_at: DateTime<Utc>,
        max_guests: u32,
        require_approval: bool,
    ) -> Invite {
        let invite = Invite {
            id: new_id(),
            token: generate_token(),
            session_id: session_id.to_string(),
            directory: directory.to_string(),
            role,
            expires_at,
            max_guests: max_guests.max(1),
            require_approval,
        };
        self.invites
            .write()
            .expect("share invites lock poisoned")
            .insert(invite.id.clone(), invite.clone());
        invite
    }

    /// Revoke an invite and every guest admitted through it. Returns the
    /// dropped guests (`None` when the invite is unknown); their leases are
    /// cancelled.
    pub fn revoke_invite(&self, id: &str) -> Option<Vec<Guest>> {
        let mut invites = self.invites.write().expect("share invites lock poisoned");
        invites.remove(id)?;
        let dropped = self.drop_guests_where(|g| g.invite_id == id);
        drop(invites);
        self.pending_joins
            .lock()
            .expect("share joins lock poisoned")
            .retain(|_, j| j.invite_id != id);
        Some(dropped)
    }

    /// Remove guests matching `pred` and cancel their leases. Caller may hold
    /// the `invites` lock (lock order invites -> guests -> leases).
    fn drop_guests_where(&self, pred: impl Fn(&Guest) -> bool) -> Vec<Guest> {
        let mut guests = self.guests.write().expect("share guests lock poisoned");
        let ids: Vec<String> = guests
            .values()
            .filter(|g| pred(g))
            .map(|g| g.id.clone())
            .collect();
        let dropped: Vec<Guest> = ids.iter().filter_map(|id| guests.remove(id)).collect();
        drop(guests);
        if !dropped.is_empty() {
            let leases = self.leases.read().expect("share leases lock poisoned");
            for lease in leases.values() {
                if dropped.iter().any(|g| g.id == lease.guest_id) {
                    lease.cancel.cancel();
                }
            }
        }
        dropped
    }

    /// Check that `invite_token` can admit one more guest named `nick`.
    /// Returns the invite and the trimmed nickname.
    fn admissible(&self, invite_token: &str, nick: &str) -> Result<(Invite, String), ShareError> {
        let nick = nick.trim();
        if nick.is_empty() || nick.chars().count() > MAX_NICK_CHARS {
            return Err(ShareError::InvalidNick);
        }
        let invites = self.invites.read().expect("share invites lock poisoned");
        let invite = invites
            .values()
            .find(|i| ct_eq(&i.token, invite_token))
            .ok_or(ShareError::InviteNotFound)?;
        if invite.expires_at <= Utc::now() {
            return Err(ShareError::InviteExpired);
        }
        let guests = self.guests.read().expect("share guests lock poisoned");
        let admitted = guests.values().filter(|g| g.invite_id == invite.id).count();
        if admitted >= invite.max_guests as usize {
            return Err(ShareError::GuestLimit(invite.max_guests));
        }
        Ok((invite.clone(), nick.to_string()))
    }

    /// Redeem an invite token. Fails when the invite is unknown, expired,
    /// full, or the nickname is blank or too long.
    pub fn add_guest(&self, invite_token: &str, nick: &str) -> Result<Guest, ShareError> {
        let nick = nick.trim();
        if nick.is_empty() || nick.chars().count() > MAX_NICK_CHARS {
            return Err(ShareError::InvalidNick);
        }
        let invites = self.invites.read().expect("share invites lock poisoned");
        let invite = invites
            .values()
            .find(|i| ct_eq(&i.token, invite_token))
            .ok_or(ShareError::InviteNotFound)?;
        let now = Utc::now();
        if invite.expires_at <= now {
            return Err(ShareError::InviteExpired);
        }
        let mut guests = self.guests.write().expect("share guests lock poisoned");
        let admitted = guests.values().filter(|g| g.invite_id == invite.id).count();
        if admitted >= invite.max_guests as usize {
            return Err(ShareError::GuestLimit(invite.max_guests));
        }
        let guest = Guest {
            id: new_id(),
            nick: nick.to_string(),
            token: generate_token(),
            invite_id: invite.id.clone(),
            joined_at: now,
            role: invite.role,
        };
        guests.insert(guest.id.clone(), guest.clone());
        Ok(guest)
    }

    /// Remove a single guest (the invite stays valid for others) and cancel
    /// its leases. Returns the removed guest.
    pub fn revoke_guest(&self, id: &str) -> Option<Guest> {
        self.drop_guests_where(|g| g.id == id).into_iter().next()
    }

    /// Change a guest's role. Returns the updated guest.
    pub fn set_guest_role(&self, id: &str, role: Role) -> Option<Guest> {
        let mut guests = self.guests.write().expect("share guests lock poisoned");
        let guest = guests.get_mut(id)?;
        guest.role = role;
        Some(guest.clone())
    }

    /// Rename a guest. Fails on a blank / too long nickname.
    pub fn set_guest_nick(&self, id: &str, nick: &str) -> Result<Option<Guest>, ShareError> {
        let nick = nick.trim();
        if nick.is_empty() || nick.chars().count() > MAX_NICK_CHARS {
            return Err(ShareError::InvalidNick);
        }
        let mut guests = self.guests.write().expect("share guests lock poisoned");
        let Some(guest) = guests.get_mut(id) else {
            return Ok(None);
        };
        guest.nick = nick.to_string();
        Ok(Some(guest.clone()))
    }

    // ---- host approval queue -------------------------------------------

    /// Park a join request for host approval. Validates the invite, the
    /// nickname and the guest limit up front (the limit is checked again on
    /// admission). The receiver yields the host decision; dropping it (guest
    /// timeout) leaves the request to [`Self::cancel_join`].
    pub fn ask_join(
        &self,
        invite_token: &str,
        nick: &str,
    ) -> Result<(JoinRequestView, oneshot::Receiver<bool>), ShareError> {
        let (invite, nick) = self.admissible(invite_token, nick)?;
        let (tx, rx) = oneshot::channel();
        let req = JoinRequest {
            id: new_id(),
            nick,
            invite_id: invite.id.clone(),
            session_id: invite.session_id.clone(),
            directory: invite.directory.clone(),
            created_at: Utc::now(),
            tx,
        };
        let view = req.view();
        self.pending_joins
            .lock()
            .expect("share joins lock poisoned")
            .insert(req.id.clone(), req);
        Ok((view, rx))
    }

    /// Deliver the host decision for a pending request. `None` when the
    /// request is unknown (already decided, timed out or revoked).
    pub fn decide_join(&self, request_id: &str, approve: bool) -> Option<DecidedJoin> {
        let req = self
            .pending_joins
            .lock()
            .expect("share joins lock poisoned")
            .remove(request_id)?;
        let delivered = req.tx.send(approve).is_ok();
        Some(DecidedJoin {
            session_id: req.session_id,
            directory: req.directory,
            delivered,
        })
    }

    /// Drop a pending request (guest-side timeout). Returns whether it existed.
    pub fn cancel_join(&self, request_id: &str) -> bool {
        self.pending_joins
            .lock()
            .expect("share joins lock poisoned")
            .remove(request_id)
            .is_some()
    }

    /// Pending join requests for one session (host status view).
    pub fn pending_joins(&self, session_id: &str) -> Vec<JoinRequestView> {
        self.pending_joins
            .lock()
            .expect("share joins lock poisoned")
            .values()
            .filter(|j| j.session_id == session_id)
            .map(JoinRequest::view)
            .collect()
    }

    // ---- turn leases ---------------------------------------------------

    /// Record a new lease for `guest` on `session_id`. The caller must have
    /// claimed the session turn slot first.
    pub fn insert_lease(&self, session_id: &str, guest: &Guest) -> Lease {
        let lease = Lease {
            id: new_id(),
            session_id: session_id.to_string(),
            guest_id: guest.id.clone(),
            nick: guest.nick.clone(),
            cancel: CancellationToken::new(),
            assistant_idx: None,
            last_activity: Instant::now(),
        };
        self.leases
            .write()
            .expect("share leases lock poisoned")
            .insert(lease.id.clone(), lease.clone());
        lease
    }

    /// The lease `id` if it belongs to `guest_id` (and refresh its activity).
    pub fn guest_lease(&self, id: &str, guest_id: &str) -> Option<Lease> {
        let mut leases = self.leases.write().expect("share leases lock poisoned");
        let lease = leases.get_mut(id).filter(|l| l.guest_id == guest_id)?;
        lease.last_activity = Instant::now();
        Some(lease.clone())
    }

    /// Remember the working assistant message index of a lease.
    pub fn set_lease_assistant(&self, id: &str, idx: usize) {
        if let Some(lease) = self
            .leases
            .write()
            .expect("share leases lock poisoned")
            .get_mut(id)
        {
            lease.assistant_idx = Some(idx);
        }
    }

    /// Remove a lease. Exactly one caller wins; it must release the turn.
    pub fn remove_lease(&self, id: &str) -> Option<Lease> {
        self.leases
            .write()
            .expect("share leases lock poisoned")
            .remove(id)
    }

    /// True when `guest_id` currently holds a lease on `session_id`.
    pub fn guest_holds_lease(&self, guest_id: &str, session_id: &str) -> bool {
        self.leases
            .read()
            .expect("share leases lock poisoned")
            .values()
            .any(|l| l.guest_id == guest_id && l.session_id == session_id)
    }

    /// Cancel every lease held by `guest_id` (role downgrade to viewer). The
    /// lease owners release the turn when they observe the cancel.
    pub fn cancel_guest_leases(&self, guest_id: &str) -> usize {
        let leases = self.leases.read().expect("share leases lock poisoned");
        let mut n = 0;
        for lease in leases.values().filter(|l| l.guest_id == guest_id) {
            if !lease.cancel.is_cancelled() {
                lease.cancel.cancel();
                n += 1;
            }
        }
        n
    }

    /// Cancel leases idle for longer than `idle` (a guest that vanished).
    /// Returns how many were cancelled.
    pub fn cancel_idle_leases(&self, idle: std::time::Duration) -> usize {
        let leases = self.leases.read().expect("share leases lock poisoned");
        let mut n = 0;
        for lease in leases.values() {
            if lease.last_activity.elapsed() > idle && !lease.cancel.is_cancelled() {
                lease.cancel.cancel();
                n += 1;
            }
        }
        n
    }

    /// Return the guest for a bearer token if it is still admitted, i.e. its
    /// invite exists and has not expired.
    pub fn validate_guest_token(&self, token: &str) -> Option<Guest> {
        let invites = self.invites.read().expect("share invites lock poisoned");
        let guests = self.guests.read().expect("share guests lock poisoned");
        let guest = guests.values().find(|g| ct_eq(&g.token, token))?;
        let invite = invites.get(&guest.invite_id)?;
        (invite.expires_at > Utc::now()).then(|| guest.clone())
    }

    /// Drop expired invites and their guests. Returns the number of invites removed.
    pub fn cleanup_expired(&self) -> usize {
        let now = Utc::now();
        let mut invites = self.invites.write().expect("share invites lock poisoned");
        let expired: Vec<String> = invites
            .values()
            .filter(|i| i.expires_at <= now)
            .map(|i| i.id.clone())
            .collect();
        for id in &expired {
            invites.remove(id);
        }
        if !expired.is_empty() {
            self.drop_guests_where(|g| expired.contains(&g.invite_id));
            drop(invites);
            self.pending_joins
                .lock()
                .expect("share joins lock poisoned")
                .retain(|_, j| !expired.contains(&j.invite_id));
        }
        expired.len()
    }

    /// Invites + guests for one session (host `GET /session/{id}/share`).
    pub fn session_view(&self, session_id: &str) -> (Vec<Invite>, Vec<Guest>) {
        let invites: Vec<Invite> = self
            .invites
            .read()
            .expect("share invites lock poisoned")
            .values()
            .filter(|i| i.session_id == session_id)
            .cloned()
            .collect();
        let ids: Vec<String> = invites.iter().map(|i| i.id.clone()).collect();
        let guests: Vec<Guest> = self
            .guests
            .read()
            .expect("share guests lock poisoned")
            .values()
            .filter(|g| ids.contains(&g.invite_id))
            .cloned()
            .collect();
        (invites, guests)
    }

    /// Admitted guests of one session (through any of its live invites).
    pub fn session_guests(&self, session_id: &str) -> Vec<Guest> {
        self.session_view(session_id).1
    }

    /// True when at least one guest is admitted to `session_id`.
    pub fn session_has_guests(&self, session_id: &str) -> bool {
        !self.session_guests(session_id).is_empty()
    }

    /// True when any session of `directory` has an admitted guest (file locks
    /// and stale checks are only enforced then).
    pub fn directory_has_guests(&self, directory: &str) -> bool {
        let norm = |d: &str| {
            let d = d.replace('\\', "/");
            let d = d.trim_end_matches('/').to_string();
            if cfg!(windows) { d.to_lowercase() } else { d }
        };
        let want = norm(directory);
        let now = Utc::now();
        let invites = self.invites.read().expect("share invites lock poisoned");
        let ids: Vec<&String> = invites
            .values()
            .filter(|i| i.expires_at > now && norm(&i.directory) == want)
            .map(|i| &i.id)
            .collect();
        if ids.is_empty() {
            return false;
        }
        self.guests
            .read()
            .expect("share guests lock poisoned")
            .values()
            .any(|g| ids.contains(&&g.invite_id))
    }

    /// The guest currently holding a turn lease on `session_id`, if any.
    pub fn lease_holder(&self, session_id: &str) -> Option<(String, String)> {
        self.leases
            .read()
            .expect("share leases lock poisoned")
            .values()
            .find(|l| l.session_id == session_id && !l.cancel.is_cancelled())
            .map(|l| (l.guest_id.clone(), l.nick.clone()))
    }

    /// Find an invite by id (host `GET /share/{invite}/qr.svg`).
    pub fn find_invite(&self, id: &str) -> Option<Invite> {
        self.invites
            .read()
            .expect("share invites lock poisoned")
            .get(id)
            .cloned()
    }

    /// Find an invite by its secret token (guest `POST /s/api/join`).
    pub fn find_invite_by_token(&self, token: &str) -> Option<Invite> {
        self.invites
            .read()
            .expect("share invites lock poisoned")
            .values()
            .find(|i| ct_eq(&i.token, token))
            .cloned()
    }

    /// Find a guest by id (host `PATCH /share/guest/{id}`).
    pub fn find_guest(&self, id: &str) -> Option<Guest> {
        self.guests
            .read()
            .expect("share guests lock poisoned")
            .get(id)
            .cloned()
    }

    /// True when at least one unexpired invite exists.
    pub fn has_active_invites(&self) -> bool {
        let now = Utc::now();
        self.invites
            .read()
            .expect("share invites lock poisoned")
            .values()
            .any(|i| i.expires_at > now)
    }
}

impl JoinRequest {
    fn view(&self) -> JoinRequestView {
        JoinRequestView {
            id: self.id.clone(),
            nick: self.nick.clone(),
            invite_id: self.invite_id.clone(),
            session_id: self.session_id.clone(),
            directory: self.directory.clone(),
            created_at: self.created_at,
        }
    }
}

/// 256 bits of randomness as 64 lowercase hex characters (same scheme as the
/// engine's auth token).
pub fn generate_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Constant-time string comparison for secrets.
fn ct_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use chrono::Duration;

    use super::*;

    fn in_future() -> DateTime<Utc> {
        Utc::now() + Duration::hours(1)
    }

    #[test]
    fn token_is_64_hex() {
        let t = generate_token();
        assert_eq!(t.len(), 64);
        assert!(t.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn guest_lifecycle() {
        let r = ShareRegistry::new();
        let inv = r.create_invite("s1", "/p", Role::Viewer, in_future(), 1, false);
        let g = r.add_guest(&inv.token, "  Ala ").unwrap();
        assert_eq!(g.nick, "Ala");
        assert!(r.validate_guest_token(&g.token).is_some());
        assert!(matches!(
            r.add_guest(&inv.token, "Bob"),
            Err(ShareError::GuestLimit(1))
        ));
        assert!(r.revoke_guest(&g.id).is_some());
        assert!(r.validate_guest_token(&g.token).is_none());
    }

    #[test]
    fn revoking_invite_drops_its_guests() {
        let r = ShareRegistry::new();
        let inv = r.create_invite("s1", "/p", Role::Collaborator, in_future(), 5, true);
        let g = r.add_guest(&inv.token, "Ala").unwrap();
        assert_eq!(r.revoke_invite(&inv.id).map(|g| g.len()), Some(1));
        assert!(r.validate_guest_token(&g.token).is_none());
        assert!(!r.has_active_invites());
    }

    #[test]
    fn expired_invite_rejects_and_is_cleaned() {
        let r = ShareRegistry::new();
        let past = Utc::now() - Duration::seconds(1);
        let inv = r.create_invite("s1", "/p", Role::Viewer, past, 2, false);
        assert!(matches!(
            r.add_guest(&inv.token, "Ala"),
            Err(ShareError::InviteExpired)
        ));
        assert_eq!(r.cleanup_expired(), 1);
        assert!(matches!(
            r.add_guest(&inv.token, "Ala"),
            Err(ShareError::InviteNotFound)
        ));
    }

    #[test]
    fn rejects_bad_nick_and_unknown_token() {
        let r = ShareRegistry::new();
        let inv = r.create_invite("s1", "/p", Role::Viewer, in_future(), 2, false);
        assert!(matches!(
            r.add_guest(&inv.token, "   "),
            Err(ShareError::InvalidNick)
        ));
        assert!(matches!(
            r.add_guest("nope", "Ala"),
            Err(ShareError::InviteNotFound)
        ));
    }

    #[test]
    fn guest_inherits_invite_role_and_can_be_changed() {
        let r = ShareRegistry::new();
        let inv = r.create_invite("s1", "/p", Role::Viewer, in_future(), 2, false);
        let g = r.add_guest(&inv.token, "Ala").unwrap();
        assert_eq!(g.role, Role::Viewer);
        r.set_guest_role(&g.id, Role::Collaborator).unwrap();
        assert_eq!(
            r.validate_guest_token(&g.token).unwrap().role,
            Role::Collaborator
        );
        assert!(r.set_guest_role("nope", Role::Viewer).is_none());
        assert!(r.set_guest_nick(&g.id, " ").is_err());
        assert_eq!(r.set_guest_nick(&g.id, "Ola").unwrap().unwrap().nick, "Ola");
    }

    #[test]
    fn guest_token_dies_when_invite_expires() {
        let r = ShareRegistry::new();
        let inv = r.create_invite(
            "s1",
            "/p",
            Role::Viewer,
            Utc::now() + Duration::milliseconds(50),
            2,
            false,
        );
        let g = r.add_guest(&inv.token, "Ala").unwrap();
        assert!(r.validate_guest_token(&g.token).is_some());
        std::thread::sleep(std::time::Duration::from_millis(80));
        assert!(r.validate_guest_token(&g.token).is_none());
        assert_eq!(r.cleanup_expired(), 1);
        assert!(r.find_guest(&g.id).is_none());
    }

    #[tokio::test]
    async fn approval_queue_delivers_decision() {
        let r = ShareRegistry::new();
        let inv = r.create_invite("s1", "/p", Role::Collaborator, in_future(), 2, true);
        let (req, rx) = r.ask_join(&inv.token, " Ala ").unwrap();
        assert_eq!(req.nick, "Ala");
        assert_eq!(r.pending_joins("s1").len(), 1);
        let decided = r.decide_join(&req.id, true).unwrap();
        assert!(decided.delivered);
        assert!(rx.await.unwrap());
        assert!(r.decide_join(&req.id, true).is_none());
        assert!(r.pending_joins("s1").is_empty());

        let (req, rx) = r.ask_join(&inv.token, "Bob").unwrap();
        drop(rx);
        assert!(!r.decide_join(&req.id, false).unwrap().delivered);
        assert!(r.ask_join("bogus", "Bob").is_err());
    }

    #[test]
    fn revoking_guest_cancels_its_lease() {
        let r = ShareRegistry::new();
        let inv = r.create_invite("s1", "/p", Role::Collaborator, in_future(), 2, false);
        let g = r.add_guest(&inv.token, "Ala").unwrap();
        let other = r.add_guest(&inv.token, "Bob").unwrap();
        let lease = r.insert_lease("s1", &g);
        assert!(r.guest_holds_lease(&g.id, "s1"));
        assert!(r.guest_lease(&lease.id, &other.id).is_none());
        assert!(r.guest_lease(&lease.id, &g.id).is_some());
        r.revoke_guest(&g.id).unwrap();
        assert!(lease.cancel.is_cancelled());
        assert!(r.remove_lease(&lease.id).is_some());
        assert!(r.remove_lease(&lease.id).is_none());
    }

    #[test]
    fn downgrade_cancels_only_that_guests_leases() {
        let r = ShareRegistry::new();
        let inv = r.create_invite("s1", "/p", Role::Collaborator, in_future(), 3, false);
        let ala = r.add_guest(&inv.token, "Ala").unwrap();
        let bob = r.add_guest(&inv.token, "Bob").unwrap();
        let ala_lease = r.insert_lease("s1", &ala);
        let bob_lease = r.insert_lease("s1", &bob);
        assert_eq!(r.cancel_guest_leases(&ala.id), 1);
        assert!(ala_lease.cancel.is_cancelled());
        assert!(!bob_lease.cancel.is_cancelled());
        // Already cancelled leases are not counted twice.
        assert_eq!(r.cancel_guest_leases(&ala.id), 0);
    }

    #[test]
    fn expired_invite_guest_loses_access_to_leases() {
        let r = ShareRegistry::new();
        let inv = r.create_invite(
            "s1",
            "/p",
            Role::Collaborator,
            Utc::now() + Duration::milliseconds(50),
            2,
            false,
        );
        let g = r.add_guest(&inv.token, "Ala").unwrap();
        let lease = r.insert_lease("s1", &g);
        std::thread::sleep(std::time::Duration::from_millis(80));
        // The token no longer validates, so the server cannot act on the lease.
        assert!(r.validate_guest_token(&g.token).is_none());
        assert_eq!(r.cleanup_expired(), 1);
        // Cleanup cancels the lease, so its watcher releases the turn.
        assert!(lease.cancel.is_cancelled());
    }

    #[test]
    fn idle_leases_are_cancelled() {
        let r = ShareRegistry::new();
        let inv = r.create_invite("s1", "/p", Role::Collaborator, in_future(), 2, false);
        let g = r.add_guest(&inv.token, "Ala").unwrap();
        let lease = r.insert_lease("s1", &g);
        assert_eq!(r.cancel_idle_leases(std::time::Duration::from_secs(60)), 0);
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert_eq!(r.cancel_idle_leases(std::time::Duration::from_millis(1)), 1);
        assert!(lease.cancel.is_cancelled());
    }
}
