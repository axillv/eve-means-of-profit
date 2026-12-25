//! What one unit costs to haul and how a whole cargo's charge splits between its lines.
#![deny(
    clippy::arithmetic_side_effects,
    clippy::float_arithmetic,
    clippy::as_conversions,
    clippy::integer_division
)]

use super::{CargoLine, FreightError, FreightQuote, Packing, RateCard, check_rate_card, quote};
use crate::industry::TypeId;
use crate::money::Money;
use crate::volume::Volume;

/// The part of a unit's freight that grows with the number of units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitCharge {
    /// The per m³ charge for one unit.
    pub volume: Money,
    /// The collateral charge for one unit.
    pub collateral: Money,
    /// `volume` plus `collateral`; contract, jump and minimum prices are excluded.
    pub total: Money,
}

/// One cargo line's part of a whole-cargo quote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineShare {
    pub type_id: TypeId,
    pub units: u64,
    /// The line's per m³ charge.
    pub volume: Money,
    /// The line's collateral charge.
    pub collateral: Money,
    /// The line's share of contract price, jump price, minimum top-up and rounding.
    pub fixed: Money,
    /// `volume`, `collateral` and `fixed` added together.
    pub total: Money,
}

/// A whole-cargo quote with its charge split between the cargo's lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedQuote {
    pub quote: FreightQuote,
    pub lines: Vec<LineShare>,
}

/// The freight on one unit of an item, for rates that grow with units.
pub fn unit_charge(
    card: &RateCard,
    type_id: TypeId,
    unit_volume: Volume,
    unit_value: Money,
) -> Result<UnitCharge, FreightError> {
    check_rate_card(card)?;
    let too_big = card.max_m3.is_some_and(|max| unit_volume > max);
    let too_valuable = card.max_collateral.is_some_and(|max| unit_value > max);
    let negative = unit_volume < Volume::default() || unit_value < Money::ZERO;
    if too_big || too_valuable || negative {
        return Err(FreightError::CannotCarry(type_id));
    }
    let volume = match card.per_m3 {
        Some(price) => price
            .checked_mul_volume(unit_volume)
            .ok_or(FreightError::Overflow)?,
        None => Money::ZERO,
    };
    let collateral = match card.collateral {
        Some(rate) => unit_value
            .checked_mul_rate(rate)
            .ok_or(FreightError::Overflow)?,
        None => Money::ZERO,
    };
    let total = volume
        .checked_add(collateral)
        .ok_or(FreightError::Overflow)?;
    Ok(UnitCharge {
        volume,
        collateral,
        total,
    })
}

/// Quotes the whole cargo with a minimum-aware top-up, then splits the charge by cargo line.
pub fn shared_quote(
    card: &RateCard,
    jumps: u32,
    cargo: &[CargoLine],
) -> Result<SharedQuote, FreightError> {
    let quoted = quote(card, jumps, cargo, Packing::TopUp)?;
    let mut details = Vec::new();
    let mut total_volume = Volume::default();
    let mut variable_total = Money::ZERO;
    for line in cargo.iter().filter(|line| line.units > 0) {
        let volume = line
            .unit_volume
            .checked_mul_qty(line.units)
            .ok_or(FreightError::Overflow)?;
        let value = line
            .unit_value
            .checked_mul_qty(line.units)
            .ok_or(FreightError::Overflow)?;
        let volume_charge = match card.per_m3 {
            Some(price) => price
                .checked_mul_volume(volume)
                .ok_or(FreightError::Overflow)?,
            None => Money::ZERO,
        };
        let collateral_charge = match card.collateral {
            Some(rate) => value.checked_mul_rate(rate).ok_or(FreightError::Overflow)?,
            None => Money::ZERO,
        };
        let variable = volume_charge
            .checked_add(collateral_charge)
            .ok_or(FreightError::Overflow)?;
        variable_total = variable_total
            .checked_add(variable)
            .ok_or(FreightError::Overflow)?;
        total_volume = total_volume
            .checked_add(volume)
            .ok_or(FreightError::Overflow)?;
        details.push(LineDetail {
            type_id: line.type_id,
            units: line.units,
            volume_charge,
            collateral_charge,
            volume,
        });
    }
    let fixed_total = quoted
        .total
        .checked_sub(variable_total)
        .ok_or(FreightError::Overflow)?;
    let split_by_volume = total_volume > Volume::default();
    let weights: Vec<Weight> = details
        .iter()
        .map(|line| Weight {
            type_id: line.type_id,
            size: if split_by_volume {
                i128::from(line.volume.ten_thousandths())
            } else {
                i128::from(line.units)
            },
        })
        .collect();
    let fixed_shares = allocate_fixed(fixed_total, &weights)?;
    let mut lines = Vec::with_capacity(details.len());
    for (detail, fixed) in details.into_iter().zip(fixed_shares) {
        let variable = detail
            .volume_charge
            .checked_add(detail.collateral_charge)
            .ok_or(FreightError::Overflow)?;
        let total = variable.checked_add(fixed).ok_or(FreightError::Overflow)?;
        lines.push(LineShare {
            type_id: detail.type_id,
            units: detail.units,
            volume: detail.volume_charge,
            collateral: detail.collateral_charge,
            fixed,
            total,
        });
    }
    Ok(SharedQuote {
        quote: quoted,
        lines,
    })
}

struct LineDetail {
    type_id: TypeId,
    units: u64,
    volume_charge: Money,
    collateral_charge: Money,
    volume: Volume,
}

struct Weight {
    type_id: TypeId,
    size: i128,
}

/// Splits `fixed` by weight, handing the rounding rest to the largest remainders; ties go to the
/// lower type id, then to the earlier line.
fn allocate_fixed(fixed: Money, weights: &[Weight]) -> Result<Vec<Money>, FreightError> {
    if weights.is_empty() {
        return Ok(Vec::new());
    }
    let total_weight = weights.iter().try_fold(0_i128, |sum, weight| {
        sum.checked_add(weight.size).ok_or(FreightError::Overflow)
    })?;
    if total_weight <= 0 {
        return Ok(vec![Money::ZERO; weights.len()]);
    }
    let magnitude = fixed
        .ten_thousandths()
        .checked_abs()
        .ok_or(FreightError::Overflow)?;
    let negative = fixed < Money::ZERO;
    let amount = i128::from(magnitude);
    let mut shares: Vec<i64> = Vec::with_capacity(weights.len());
    let mut remainders: Vec<(usize, i128, TypeId)> = Vec::with_capacity(weights.len());
    let mut placed = 0_i128;
    for (index, weight) in weights.iter().enumerate() {
        let product = amount
            .checked_mul(weight.size)
            .ok_or(FreightError::Overflow)?;
        let share = product
            .checked_div(total_weight)
            .ok_or(FreightError::Overflow)?;
        let remainder = product
            .checked_rem(total_weight)
            .ok_or(FreightError::Overflow)?;
        let share = i64::try_from(share).ok().ok_or(FreightError::Overflow)?;
        shares.push(share);
        remainders.push((index, remainder, weight.type_id));
        placed = placed
            .checked_add(i128::from(share))
            .ok_or(FreightError::Overflow)?;
    }
    let rest = amount
        .checked_sub(placed)
        .ok_or(FreightError::Overflow)?
        .checked_abs()
        .ok_or(FreightError::Overflow)?;
    let rest = usize::try_from(rest).ok().ok_or(FreightError::Overflow)?;
    remainders.sort_by(|(a_index, a_rem, a_type), (b_index, b_rem, b_type)| {
        b_rem
            .cmp(a_rem)
            .then_with(|| a_type.cmp(b_type))
            .then_with(|| a_index.cmp(b_index))
    });
    for (index, _, _) in remainders.iter().take(rest) {
        if let Some(share) = shares.get_mut(*index) {
            *share = share.checked_add(1).ok_or(FreightError::Overflow)?;
        }
    }
    let mut allocated = Vec::with_capacity(shares.len());
    for share in shares {
        let signed = if negative {
            share.checked_neg().ok_or(FreightError::Overflow)?
        } else {
            share
        };
        allocated.push(Money::from_ten_thousandths(signed));
    }
    Ok(allocated)
}

#[cfg(test)]
mod tests;
