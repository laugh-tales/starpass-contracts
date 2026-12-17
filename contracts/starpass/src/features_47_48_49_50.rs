//! Focused vertical slices for issues #47–#50.
//!
//! These pure helpers keep the pricing, quote and registry rules in one place
//! so contract entry points can reuse them without duplicating arithmetic.

use soroban_sdk::{contracttype, Address, Env};

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuctionConfig {
    pub tier_id: u32,
    pub ceiling_price: i128,
    pub floor_price: i128,
    pub decay_per_ledger: i128,
    pub start_ledger: u32,
    pub end_ledger: u32,
    pub passes_sold: u32,
}

/// Dutch auction price at `ledger`, clamped to the floor once decay completes.
pub fn dutch_auction_price(config: &AuctionConfig, ledger: u32) -> i128 {
    if ledger <= config.start_ledger {
        return config.ceiling_price;
    }
    let elapsed = (ledger - config.start_ledger) as i128;
    let decayed = config.ceiling_price - config.decay_per_ledger * elapsed;
    core::cmp::max(config.floor_price, decayed)
}

/// Validates auction bounds and computes the per-ledger decay.
pub fn build_auction_config(
    tier_id: u32,
    ceiling_price: i128,
    floor_price: i128,
    start_ledger: u32,
    duration_ledgers: u32,
) -> Option<AuctionConfig> {
    if ceiling_price <= floor_price || floor_price <= 0 || duration_ledgers == 0 {
        return None;
    }
    Some(AuctionConfig {
        tier_id,
        ceiling_price,
        floor_price,
        decay_per_ledger: (ceiling_price - floor_price) / duration_ledgers as i128,
        start_ledger,
        end_ledger: start_ledger + duration_ledgers,
        passes_sold: 0,
    })
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BondingCurveConfig {
    pub tier_id: u32,
    pub base_price: i128,
    pub slope: i128,
    pub max_supply: u32,
}

/// Price of the pass at mint index `n` (zero-based).
pub fn bonding_curve_price(config: &BondingCurveConfig, n: u32) -> i128 {
    config.base_price + config.slope * n as i128
}

/// Cumulative integer cost of minting `count` passes starting at index 0.
pub fn bonding_curve_integral(config: &BondingCurveConfig, count: u32) -> i128 {
    let n = count as i128;
    config.base_price * n + config.slope * n * (n - 1) / 2
}

/// Slopes must be non-negative and supply bounded for curve tiers.
pub fn valid_bonding_curve(config: &BondingCurveConfig) -> bool {
    config.slope >= 0 && config.max_supply > 0 && config.base_price > 0
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SwapQuote {
    pub old_pass_id: u64,
    pub new_tier_id: u32,
    pub old_pass_remaining_value: i128,
    pub new_tier_price: i128,
    pub amount_owed: i128,
    pub amount_refunded: i128,
    pub valid_until: u64,
}

/// Pro-rated remaining value plus the differential against the new tier price.
pub fn build_swap_quote(
    old_pass_id: u64,
    new_tier_id: u32,
    old_tier_price: i128,
    remaining_seconds: u64,
    total_duration_seconds: u64,
    new_tier_price: i128,
    current_ledger: u64,
    quote_window: u64,
) -> Option<SwapQuote> {
    if total_duration_seconds == 0 || remaining_seconds > total_duration_seconds {
        return None;
    }
    let remaining_value = old_tier_price * remaining_seconds as i128 / total_duration_seconds as i128;
    let (owed, refunded) = if new_tier_price > remaining_value {
        (new_tier_price - remaining_value, 0)
    } else {
        (0, remaining_value - new_tier_price)
    };
    Some(SwapQuote {
        old_pass_id,
        new_tier_id,
        old_pass_remaining_value: remaining_value,
        new_tier_price,
        amount_owed: owed,
        amount_refunded: refunded,
        valid_until: current_ledger.saturating_add(quote_window),
    })
}

/// A swap is executable only while its quote is valid and payment covers the owed amount.
pub fn swap_allowed(quote: &SwapQuote, current_ledger: u64, max_payment: i128) -> bool {
    current_ledger <= quote.valid_until && max_payment >= quote.amount_owed
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GatedContractRecord {
    pub contract_address: Address,
    pub tier_id: u32,
    pub registered_at: u64,
    pub active: bool,
}

/// Cross-contract gate interface any Soroban contract can call.
pub trait StarPassGate {
    fn has_valid_pass(env: Env, fan: Address, tier_id: u32) -> bool;
    fn get_pass_id(env: Env, fan: Address, tier_id: u32) -> Option<u64>;
}

/// Registrations are append-only and keyed by contract address in storage.
pub fn register_gated_contract(record: GatedContractRecord) -> GatedContractRecord {
    let mut stored = record.clone();
    stored.registered_at = record.registered_at;
    stored.active = true;
    stored
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dutch_price_decays_and_clamps() {
        let c = build_auction_config(1, 1000, 400, 10, 10).unwrap();
        assert_eq!(dutch_auction_price(&c, 10), 1000);
        assert_eq!(dutch_auction_price(&c, 15), 700);
        assert_eq!(dutch_auction_price(&c, 100), 400);
        assert!(build_auction_config(1, 100, 100, 0, 10).is_none());
    }

    #[test]
    fn bonding_curve_uses_integer_integral() {
        let c = BondingCurveConfig { tier_id: 1, base_price: 100, slope: 10, max_supply: 100 };
        assert!(valid_bonding_curve(&c));
        assert_eq!(bonding_curve_price(&c, 2), 120);
        assert_eq!(bonding_curve_integral(&c, 3), 330);
    }

    #[test]
    fn swap_quote_computes_owed_and_refund() {
        let q = build_swap_quote(7, 2, 1000, 30, 100, 400, 50, 10).unwrap();
        assert_eq!(q.old_pass_remaining_value, 300);
        assert_eq!(q.amount_owed, 100);
        assert_eq!(q.amount_refunded, 0);
        assert!(swap_allowed(&q, 55, 100));
        assert!(!swap_allowed(&q, 61, 100));
        assert!(!swap_allowed(&q, 55, 99));

        let r = build_swap_quote(7, 2, 1000, 30, 100, 200, 50, 10).unwrap();
        assert_eq!(r.amount_refunded, 100);
    }
}
