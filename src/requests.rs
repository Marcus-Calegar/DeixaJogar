//! Ciclo de vida dos pedidos de acesso. O `secret` de cada pedido só é entregue a quem o criou e é
//! a única forma de consultar o resultado, cancelar ou receber a autorização de jogo.
use serde::Serialize;

pub const REQUEST_TTL_MS: u64 = 10 * 60 * 1000;
pub const MAX_PENDING: usize = 20;

#[derive(Debug, Clone, Serialize)]
pub struct JoinRequest {
    pub id: String,
    #[serde(skip)]
    pub secret: String,
    pub guest_name: String,
    pub game_id: String,
    pub game_name: String,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestStatus {
    Pending,
    Approved { session_id: String },
    Rejected { reason: String },
    Expired,
    Cancelled,
}

struct Tracked {
    id: String,
    secret: String,
    status: RequestStatus,
    at_ms: u64,
}

#[derive(Default)]
pub struct RequestBook {
    pending: Vec<JoinRequest>,
    handled: Vec<Tracked>,
}

impl RequestBook {
    pub fn pending(&self) -> &[JoinRequest] {
        &self.pending
    }

    /// Retorna `false` quando a fila está cheia.
    pub fn add(&mut self, req: JoinRequest) -> bool {
        if self.pending.len() >= MAX_PENDING {
            return false;
        }
        self.pending.push(req);
        true
    }

    /// Retira o pedido da fila. Para o convidado ele segue "pendente" até `resolve`.
    pub fn take(&mut self, id: &str, now_ms: u64) -> Option<JoinRequest> {
        let pos = self.pending.iter().position(|r| r.id == id)?;
        let req = self.pending.remove(pos);
        self.handled.push(Tracked {
            id: req.id.clone(),
            secret: req.secret.clone(),
            status: RequestStatus::Pending,
            at_ms: now_ms,
        });
        Some(req)
    }

    pub fn resolve(&mut self, id: &str, status: RequestStatus) {
        if let Some(t) = self.handled.iter_mut().find(|t| t.id == id) {
            t.status = status;
        }
    }

    pub fn status(&self, id: &str, secret: &str) -> Option<RequestStatus> {
        if self.pending.iter().any(|r| r.id == id && r.secret == secret) {
            return Some(RequestStatus::Pending);
        }
        self.handled
            .iter()
            .find(|t| t.id == id && t.secret == secret)
            .map(|t| t.status.clone())
    }

    pub fn cancel(&mut self, id: &str, secret: &str, now_ms: u64) -> bool {
        if !self.pending.iter().any(|r| r.id == id && r.secret == secret) {
            return false;
        }
        self.take(id, now_ms);
        self.resolve(id, RequestStatus::Cancelled);
        true
    }

    /// Expira pedidos abandonados. Retorna `true` se a fila visível mudou.
    pub fn prune(&mut self, now_ms: u64) -> bool {
        self.handled
            .retain(|t| now_ms.saturating_sub(t.at_ms) < REQUEST_TTL_MS);
        let old: Vec<String> = self
            .pending
            .iter()
            .filter(|r| now_ms.saturating_sub(r.created_at_ms) >= REQUEST_TTL_MS)
            .map(|r| r.id.clone())
            .collect();
        for id in &old {
            self.take(id, now_ms);
            self.resolve(id, RequestStatus::Expired);
        }
        !old.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(id: &str, at: u64) -> JoinRequest {
        JoinRequest {
            id: id.into(),
            secret: format!("segredo-{id}"),
            guest_name: "Ana".into(),
            game_id: "g".into(),
            game_name: "Jogo".into(),
            created_at_ms: at,
        }
    }

    #[test]
    fn only_the_secret_holder_sees_the_result() {
        let mut b = RequestBook::default();
        b.add(req("a", 0));
        assert_eq!(b.status("a", "segredo-a"), Some(RequestStatus::Pending));
        b.take("a", 0);
        assert_eq!(b.status("a", "segredo-a"), Some(RequestStatus::Pending));
        let ok = RequestStatus::Approved { session_id: "s".into() };
        b.resolve("a", ok.clone());
        assert_eq!(b.status("a", "segredo-a"), Some(ok));
        assert_eq!(b.status("a", "errado"), None);
        assert_eq!(b.status("a", ""), None);
    }

    #[test]
    fn secret_never_leaves_in_the_public_json() {
        let json = serde_json::to_string(&req("a", 0)).unwrap();
        assert!(!json.contains("segredo"), "{json}");
    }

    #[test]
    fn cancel_needs_the_secret() {
        let mut b = RequestBook::default();
        b.add(req("a", 0));
        assert!(!b.cancel("a", "errado", 0));
        assert_eq!(b.pending().len(), 1);
        assert!(b.cancel("a", "segredo-a", 0));
        assert!(b.pending().is_empty());
        assert_eq!(b.status("a", "segredo-a"), Some(RequestStatus::Cancelled));
    }

    #[test]
    fn abandoned_requests_expire_and_queue_is_bounded() {
        let mut b = RequestBook::default();
        for i in 0..MAX_PENDING {
            assert!(b.add(req(&i.to_string(), 0)));
        }
        assert!(!b.add(req("extra", 0)));
        assert!(!b.prune(REQUEST_TTL_MS - 1));
        assert!(b.prune(REQUEST_TTL_MS));
        assert!(b.pending().is_empty());
        assert_eq!(b.status("0", "segredo-0"), Some(RequestStatus::Expired));
        b.prune(REQUEST_TTL_MS * 2);
        assert_eq!(b.status("0", "segredo-0"), None);
    }
}
