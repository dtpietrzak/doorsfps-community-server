//! Port of `core/random.ts`: one xorshift32 stream per bot slot.

pub const fn normalize_seed(seed: u32) -> u32 {
    if seed == 0 { 0x6d2b_79f5 } else { seed }
}

type RngFn = std::sync::Arc<std::sync::Mutex<dyn FnMut() -> f64 + Send>>;

#[derive(Clone)]
pub struct BotRng {
    pub state: u32,
    /// Test-only injected stream (TS tests pass `rng: () => 0.5`,
    /// `() => seq[i++] ?? 0.5`, or any closure).
    script: Option<RngFn>,
}

impl std::fmt::Debug for BotRng {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BotRng").field("state", &self.state).field("injected", &self.script.is_some()).finish()
    }
}

impl BotRng {
    pub fn new(seed: u32) -> Self {
        Self::from_state(normalize_seed(seed))
    }

    /// A stream at an already-normalized state (`{ state }` in TS).
    pub fn from_state(state: u32) -> Self {
        Self { state, script: None }
    }

    /// Every draw returns `value` (the TS tests' `rng: () => value`).
    pub fn fixed(value: f64) -> Self {
        Self::scripted(Vec::new(), value)
    }

    /// `values` in order, then `then` on every later draw.
    pub fn scripted(values: Vec<f64>, then: f64) -> Self {
        let mut at = 0;
        Self::from_fn(move || {
            let v = values.get(at).copied().unwrap_or(then);
            at += 1;
            v
        })
    }

    /// Every draw calls `f` (the TS tests' `{ rng }` closures).
    pub fn from_fn(f: impl FnMut() -> f64 + Send + 'static) -> Self {
        Self { state: 0, script: Some(std::sync::Arc::new(std::sync::Mutex::new(f))) }
    }

    /// `nextRandom` → value in [0, 1). Named after the TS function; this is
    /// not an iterator.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> f64 {
        if let Some(f) = &self.script {
            return (f.lock().expect("rng closure"))();
        }
        let mut next = normalize_seed(self.state);
        next ^= next << 13;
        next ^= next >> 17;
        next ^= next << 5;
        self.state = next;
        f64::from(next) * 2.328_306_436_538_696_3e-10
    }
}
