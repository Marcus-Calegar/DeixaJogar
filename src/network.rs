//! Ajusta o vídeo à internet de verdade. Mandar mais do que a conexão aguenta enche filas pelo
//! caminho e a imagem some enquanto o som, leve, continua.
use crate::gamepad::MAX_PADS;
use serde::Deserialize;
use std::time::{Duration, Instant};

/// Como a imagem chegou no último segundo, segundo o navegador do amigo.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Report {
    pub received: u32,
    pub lost: u32,
    /// Quadros montados e exibíveis.
    pub decoded: u32,
}

impl Report {
    fn loss(&self) -> f64 {
        self.lost as f64 / (self.received + self.lost).max(1) as f64
    }

    fn is_bad(&self) -> bool {
        // Poucos pacotes não dizem nada: tela parada
        self.received + self.lost > 50 && (self.loss() > 0.05 || self.decoded == 0)
    }
}

#[derive(Debug)]
pub struct Throttle {
    factor: f64,
    bad: [u8; MAX_PADS],
    good_since: Option<Instant>,
    /// Cada tentativa de subir que dá errado faz esperar mais pela próxima.
    patience: Duration,
    changed_at: Option<Instant>,
}

impl Default for Throttle {
    fn default() -> Self {
        Self {
            factor: 1.0,
            bad: [0; MAX_PADS],
            good_since: None,
            patience: Self::PATIENCE,
            changed_at: None,
        }
    }
}

impl Throttle {
    const PATIENCE: Duration = Duration::from_secs(45);
    const MIN: f64 = 0.2;

    pub fn factor(&self) -> f64 {
        self.factor
    }

    pub fn restart(&mut self) {
        *self = Self::default();
    }

    /// Devolve `true` se a qualidade mudou. Mudar custa um tropeço na imagem: só com motivo firme.
    pub fn hear(&mut self, slot: usize, r: Report, now: Instant) -> bool {
        // A própria troca de qualidade perde alguns quadros; não conta contra a internet
        if self.changed_at.is_some_and(|at| now.duration_since(at) < Duration::from_secs(3)) {
            return false;
        }
        if r.is_bad() {
            self.good_since = None;
            self.bad[slot] = self.bad[slot].saturating_add(1);
            if self.bad[slot] < 3 || self.factor <= Self::MIN {
                return false;
            }
            if self.changed_at.is_some_and(|at| now.duration_since(at) < Duration::from_secs(30)) {
                self.patience = (self.patience * 2).min(Duration::from_secs(600));
            }
            return self.change(self.factor * 0.65, now);
        }
        self.bad[slot] = 0;
        let since = *self.good_since.get_or_insert(now);
        self.factor < 1.0 && now.duration_since(since) > self.patience && self.change(self.factor * 1.3, now)
    }

    fn change(&mut self, factor: f64, now: Instant) -> bool {
        self.factor = factor.clamp(Self::MIN, 1.0);
        self.bad = [0; MAX_PADS];
        self.good_since = None;
        self.changed_at = Some(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: Report = Report { received: 2000, lost: 2, decoded: 120 };
    const BAD: Report = Report { received: 1500, lost: 400, decoded: 30 };

    #[test]
    fn drops_only_when_trouble_lasts_and_returns_slowly() {
        let mut t = Throttle::default();
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        assert!(!t.hear(0, BAD, at(1)) && !t.hear(0, GOOD, at(2)), "um tropeço não muda nada");
        assert!(!t.hear(0, BAD, at(3)) && !t.hear(0, BAD, at(4)));
        assert!(t.hear(0, BAD, at(5)));
        assert!((t.factor() - 0.65).abs() < 0.01);
        assert!((6..50).all(|s| !t.hear(0, GOOD, at(s))), "não sobe logo");
        assert!((50..60).any(|s| t.hear(0, GOOD, at(s))));
        assert!(t.factor() > 0.8 && t.factor() < 0.9);
    }

    #[test]
    fn stops_insisting_when_going_up_fails() {
        let mut t = Throttle { factor: 0.65, changed_at: Some(Instant::now()), ..Default::default() };
        let start = Instant::now();
        for s in 4..8 {
            t.hear(0, BAD, start + Duration::from_secs(s));
        }
        assert_eq!(t.patience, Throttle::PATIENCE * 2);
        for s in 0..400 {
            t.hear(1, BAD, start + Duration::from_secs(20 + s));
        }
        assert_eq!(t.factor(), Throttle::MIN, "nunca chega a zero");
    }

    #[test]
    fn a_still_picture_is_not_a_bad_network() {
        let mut t = Throttle::default();
        let still = Report { received: 10, lost: 0, decoded: 0 };
        assert!((0..30).all(|s| !t.hear(0, still, Instant::now() + Duration::from_secs(s))));
    }
}
