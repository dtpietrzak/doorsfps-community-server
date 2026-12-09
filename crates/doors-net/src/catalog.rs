//! Wire catalog indices matching `server-community/shared/net/catalog.ts`.

pub const CATALOG_NONE: u8 = 255;

pub const SKILL_ORDER: &[&str] = &[
    "quick",
    "glitch",
    "rewind",
    "teleport",
    "selfHeal",
    "teamHeal",
    "leech",
    "forceField",
    "bullets",
    "hawkeyes",
    "rapidFire",
    "oneShot",
];

pub const SKILL_PRODUCT_ORDER: &[&str] = &[
    "quick",
    "quick2",
    "quick3",
    "glitch",
    "glitch2",
    "glitch3",
    "rewind",
    "rewind2",
    "rewind3",
    "teleport",
    "teleport2",
    "teleport3",
    "selfHeal",
    "selfHeal2",
    "teamHeal",
    "teamHeal2",
    "leech",
    "leech2",
    "forceField",
    "forceField2",
    "bullets",
    "bullets2",
    "bullets3",
    "hawkeyes",
    "hawkeyes2",
    "hawkeyes3",
    "rapidFire",
    "rapidFire2",
    "rapidFire3",
    "oneShot",
    "oneShot2",
    "oneShot3",
];

pub const MMS_RANK_ORDER: &[&str] = &[
    "scrap",
    "iron",
    "steel",
    "alloy",
    "titanium",
    "sentinel",
    "vanguard",
    "elite",
    "overlord",
    "singularity",
];

pub fn skill_to_index(id: Option<&str>) -> u8 {
    let Some(id) = id else {
        return CATALOG_NONE;
    };
    SKILL_ORDER
        .iter()
        .position(|&s| s == id)
        .map_or(CATALOG_NONE, |i| i as u8)
}

pub fn index_to_skill(index: u8) -> Option<&'static str> {
    if index == CATALOG_NONE {
        return None;
    }
    SKILL_ORDER.get(usize::from(index)).copied()
}

pub fn product_to_index(id: Option<&str>) -> u8 {
    let Some(id) = id else {
        return CATALOG_NONE;
    };
    SKILL_PRODUCT_ORDER
        .iter()
        .position(|&s| s == id)
        .map_or(CATALOG_NONE, |i| i as u8)
}

pub fn index_to_product(index: u8) -> Option<&'static str> {
    if index == CATALOG_NONE {
        return None;
    }
    SKILL_PRODUCT_ORDER.get(usize::from(index)).copied()
}

pub fn rank_to_index(id: Option<&str>) -> u8 {
    let Some(id) = id else {
        return CATALOG_NONE;
    };
    MMS_RANK_ORDER
        .iter()
        .position(|&s| s == id)
        .map_or(CATALOG_NONE, |i| i as u8)
}

pub fn index_to_rank(index: u8) -> Option<&'static str> {
    if index == CATALOG_NONE {
        return None;
    }
    MMS_RANK_ORDER.get(usize::from(index)).copied()
}
