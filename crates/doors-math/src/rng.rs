//! Deterministic xorshift32 simulation RNG matching `server-community/shared/sim/simRng.ts`.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SimRngDomain {
    Damage,
    Spread,
    Spawn,
    Agents,
}

impl SimRngDomain {
    #[inline]
    pub const fn tag(self) -> u32 {
        match self {
            Self::Damage => 0xd4a6_e001,
            Self::Spread => 0x5b8e_ad00,
            Self::Spawn => 0x5ba4_0001,
            Self::Agents => 0xa6e4_7501,
        }
    }
}

#[inline]
pub const fn normalize_seed(seed: u32) -> u32 {
    if seed == 0 { 0x6d2b_79f5 } else { seed }
}

#[inline]
pub const fn derive_domain_seed(match_seed: u32, domain: SimRngDomain) -> u32 {
    normalize_seed(normalize_seed(match_seed) ^ domain.tag())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SimRng {
    state: u32,
}

impl SimRng {
    #[inline]
    pub const fn new(seed: u32) -> Self {
        Self {
            state: normalize_seed(seed),
        }
    }

    #[inline]
    pub const fn get_state(&self) -> u32 {
        self.state
    }

    #[inline]
    pub fn set_state(&mut self, state: u32) {
        self.state = normalize_seed(state);
    }

    #[inline]
    pub fn next_f64(&mut self) -> f64 {
        let mut next = self.state;
        if next == 0 {
            next = 0x6d2b_79f5;
        }
        next ^= next << 13;
        next ^= next >> 17;
        next ^= next << 5;
        self.state = next;
        f64::from(next) * 2.328_306_436_538_696_3e-10
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatchSimRngStreams {
    pub match_seed: u32,
    pub damage: SimRng,
    pub spread: SimRng,
    pub spawn: SimRng,
    pub agents: SimRng,
}

impl MatchSimRngStreams {
    #[inline]
    pub const fn new(match_seed: u32) -> Self {
        let seed = normalize_seed(match_seed);
        Self {
            match_seed: seed,
            damage: SimRng::new(derive_domain_seed(seed, SimRngDomain::Damage)),
            spread: SimRng::new(derive_domain_seed(seed, SimRngDomain::Spread)),
            spawn: SimRng::new(derive_domain_seed(seed, SimRngDomain::Spawn)),
            agents: SimRng::new(derive_domain_seed(seed, SimRngDomain::Agents)),
        }
    }
}
