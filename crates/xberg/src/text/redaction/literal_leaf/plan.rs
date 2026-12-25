use super::{Error, Limits, Range, Work, projection};
use crate::extractors::security::SecurityLimits;
use crate::text::redaction::ner_terms::NerTerms;
use crate::text::redaction::patterns::national::{self, Detector};
use crate::text::redaction::patterns::{BorrowedMatch, phone, postal_code, visit_category_in};
use crate::text::redaction::strategy::category_label_str;
use crate::types::redaction::{PiiCategory, RedactionFinding, RedactionStrategy};
use std::{cell::RefCell, collections::HashSet, mem::size_of};

pub(in crate::text::redaction) struct Matchers<'a> {
    pub categories: &'a [PiiCategory],
    pub countries: &'a [String],
    pub requested: &'a HashSet<PiiCategory>,
    pub custom: &'a [(String, regex::Regex)],
    pub ner: &'a NerTerms,
    pub external: &'a NerTerms,
    pub builtins: bool,
}

#[derive(Clone, Copy)]
enum Category<'a> {
    Known(&'a PiiCategory),
    Custom(&'a str),
}
/// `"date_of_birth".len()`: the bound every built-in label had before the national categories.
const PRIOR_BUILTIN_LABEL_BOUND: usize = 13;

impl<'a> Category<'a> {
    fn custom(self) -> Option<&'a str> {
        match self {
            Self::Custom(label) => Some(label),
            Self::Known(PiiCategory::Custom(label)) => Some(label.as_str()),
            _ => None,
        }
    }
    fn label_bytes(self) -> usize {
        match self {
            Self::Custom(label) => label.len(),
            Self::Known(PiiCategory::Custom(label)) => label.len(),
            // Never below the longest label that predates the national categories, so the
            // budget reserved for existing categories stays what it was.
            Self::Known(category) => category_label_str(category).len().max(PRIOR_BUILTIN_LABEL_BOUND),
        }
    }
    fn same(self, other: Self) -> bool {
        match (self, other) {
            (Self::Known(a), Self::Known(b)) => a == b,
            _ => self.custom().is_some() && self.custom() == other.custom(),
        }
    }
    fn owned(self) -> PiiCategory {
        match self {
            Self::Known(category) => category.clone(),
            Self::Custom(label) => PiiCategory::Custom(label.to_owned()),
        }
    }
}

struct Candidate<'a> {
    raw: Range<usize>,
    identity: Range<usize>,
    decoded: bool,
    category: Category<'a>,
    detector: Option<&'static Detector>,
}

pub(in crate::text::redaction) struct LiteralMatch {
    pub raw: Range<usize>,
    pub identity: Range<usize>,
    pub decoded: bool,
    pub category: PiiCategory,
    pub detector: Option<&'static Detector>,
}

pub(in crate::text::redaction) struct LiteralPlan {
    pub source: String,
    pub decoded: String,
    pub matches: Vec<LiteralMatch>,
    pub replacements: Vec<(usize, usize, String)>,
    /// Empty, with room for the rewritten source, so applying the plan cannot fail to allocate it.
    pub output: String,
}

pub(in crate::text::redaction) fn streams(category: &PiiCategory, countries: &[String]) -> usize {
    if national::is_national(category) {
        return national::streams(category, countries);
    }
    match category {
        PiiCategory::IpAddress => 2,
        PiiCategory::PostalCode => 3 + postal_code::extra_passes(countries),
        PiiCategory::Phone => 1 + phone::extra_passes(countries),
        PiiCategory::DateOfBirth => 5,
        PiiCategory::Email | PiiCategory::Ssn | PiiCategory::CreditCard | PiiCategory::Iban | PiiCategory::SwiftBic => {
            1
        }
        _ => 0,
    }
}

impl<'a> Matchers<'a> {
    fn scan<'s>(
        &self,
        text: &'s str,
        limits: Limits,
        work: &RefCell<Work>,
        eligible: &mut impl FnMut(BorrowedMatch<'s>, Category<'a>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        if self.builtins {
            for category in self.categories {
                let count = streams(category, self.countries);
                work.borrow_mut()
                    .charge(text.len().checked_mul(count).ok_or(Error::Budget)?, limits)?;
                if matches!(category, PiiCategory::Iban | PiiCategory::PostalCode) {
                    work.borrow_mut().reserve(text.len(), limits)?;
                }
                visit_category_in(
                    text,
                    category,
                    self.countries,
                    &mut |hit| {
                        let mut budget = work.borrow_mut();
                        if matches!(category, PiiCategory::CreditCard | PiiCategory::Iban) {
                            budget.reserve(hit.text.len(), limits)?;
                        }
                        budget.charge(hit.text.len().checked_add(1).ok_or(Error::Budget)?, limits)
                    },
                    &mut |hit| eligible(hit, Category::Known(category)),
                    // National detectors buffer keyword hits and validated spans until the scan ends. ~keep
                    &mut |bytes| work.borrow_mut().reserve(bytes, limits),
                )?;
            }
        }
        let custom = self.custom.iter().map(|(label, re)| (Category::Custom(label), re));
        for (category, regex) in custom {
            self.scan_regex(text, category, regex, limits, work, eligible)?;
        }
        // External findings are matched whatever categories were requested. ~keep
        for (terms, only_requested) in [(self.ner, true), (self.external, false)] {
            if terms.is_empty() {
                continue;
            }
            work.borrow_mut().charge(text.len(), limits)?;
            for (category, span) in terms.find_charged(text, &mut || work.borrow_mut().charge(1, limits))? {
                if !only_requested || self.requested.is_empty() || self.requested.contains(category) {
                    eligible(
                        BorrowedMatch {
                            start: span.start,
                            end: span.end,
                            text: &text[span],
                            detector: None,
                        },
                        Category::Known(category),
                    )?;
                }
            }
        }
        Ok(())
    }

    fn scan_regex<'s>(
        &self,
        text: &'s str,
        category: Category<'a>,
        regex: &regex::Regex,
        limits: Limits,
        work: &RefCell<Work>,
        eligible: &mut impl FnMut(BorrowedMatch<'s>, Category<'a>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        work.borrow_mut().charge(text.len(), limits)?;
        for hit in regex.find_iter(text) {
            work.borrow_mut().charge(1, limits)?;
            if !hit.is_empty()
                && (category.custom().is_some()
                    || self.requested.is_empty()
                    || matches!(category, Category::Known(value) if self.requested.contains(value)))
            {
                eligible(
                    BorrowedMatch {
                        start: hit.start(),
                        end: hit.end(),
                        text: hit.as_str(),
                        detector: None,
                    },
                    category,
                )?;
            }
        }
        Ok(())
    }
}

fn push<'a>(
    records: &mut Vec<Candidate<'a>>,
    capacity: &mut usize,
    candidate: Candidate<'a>,
    bound: usize,
    limits: Limits,
    work: &mut Work,
) -> Result<(), Error> {
    work.charge(1, limits)?;
    if records.len() >= bound {
        return Err(Error::Budget);
    }
    if records.len() == *capacity {
        let next = capacity
            .checked_mul(2)
            .and_then(|n| n.checked_add(1))
            .ok_or(Error::Budget)?
            .min(bound);
        work.reserve(
            next.checked_mul(size_of::<Candidate<'_>>()).ok_or(Error::Budget)?,
            limits,
        )?;
        records
            .try_reserve_exact(next - records.len())
            .map_err(|_| Error::Budget)?;
        *capacity = next;
    }
    records.push(candidate);
    Ok(())
}

fn indices(count: usize) -> Result<Vec<usize>, Error> {
    let mut indices = Vec::new();
    indices.try_reserve_exact(count).map_err(|_| Error::Budget)?;
    indices.extend(0..count);
    Ok(indices)
}

fn ordered(records: &[Candidate<'_>], limits: Limits, work: &mut Work) -> Result<Vec<usize>, Error> {
    work.reserve(
        records.len().checked_mul(size_of::<usize>() * 3).ok_or(Error::Budget)?,
        limits,
    )?;
    work.charge(records.len().checked_mul(2).ok_or(Error::Budget)?, limits)?;
    let mut order = indices(records.len())?;
    let mut scratch = indices(records.len())?;
    let mut width = 1usize;
    while width < records.len() {
        let step = width.checked_mul(2).ok_or(Error::Budget)?;
        for start in (0..records.len()).step_by(step) {
            let mid = start.saturating_add(width).min(records.len());
            let end = start.saturating_add(step).min(records.len());
            let (mut left, mut right) = (start, mid);
            for target in &mut scratch[start..end] {
                work.charge(1, limits)?;
                let take_left = if left == mid {
                    false
                } else if right == end {
                    true
                } else {
                    work.charge(1, limits)?;
                    let a = &records[order[left]].raw;
                    let b = &records[order[right]].raw;
                    (a.start, std::cmp::Reverse(a.len()), order[left])
                        <= (b.start, std::cmp::Reverse(b.len()), order[right])
                };
                if take_left {
                    *target = order[left];
                    left += 1;
                } else {
                    *target = order[right];
                    right += 1;
                }
            }
        }
        std::mem::swap(&mut order, &mut scratch);
        width = step;
    }
    Ok(order)
}

fn prefer_semantic(
    records: &[Candidate<'_>],
    winner: usize,
    next: usize,
    limits: Limits,
    work: &mut Work,
) -> Result<bool, Error> {
    let (previous, candidate) = (&records[winner], &records[next]);
    if !candidate.decoded {
        return Ok(false);
    }
    work.charge(
        candidate
            .category
            .label_bytes()
            .checked_add(previous.category.label_bytes())
            .ok_or(Error::Budget)?,
        limits,
    )?;
    if !candidate.category.same(previous.category) {
        return Ok(false);
    }
    work.charge(1, limits)?;
    Ok(!previous.decoded
        || (
            candidate.identity.start,
            std::cmp::Reverse(candidate.identity.len()),
            next,
        ) < (
            previous.identity.start,
            std::cmp::Reverse(previous.identity.len()),
            winner,
        ))
}

fn semantic_coverage(
    records: &[Candidate<'_>],
    selected: &[usize],
    strategy: RedactionStrategy,
    limits: Limits,
    work: &mut Work,
) -> Result<(), Error> {
    if !matches!(strategy, RedactionStrategy::Hash | RedactionStrategy::TokenReplace) {
        return Ok(());
    }
    for required in records {
        work.charge(1, limits)?;
        if !required.decoded {
            continue;
        }
        let mut covered = false;
        for &index in selected {
            work.charge(1, limits)?;
            let identity = &records[index];
            if identity.decoded
                && identity.identity.start <= required.identity.start
                && identity.identity.end >= required.identity.end
            {
                covered = true;
                break;
            }
        }
        if !covered {
            return Err(Error::Coverage);
        }
    }
    Ok(())
}

fn selected(records: &[Candidate<'_>], order: &[usize], limits: Limits, work: &mut Work) -> Result<Vec<usize>, Error> {
    let mut selected = Vec::new();
    selected.try_reserve_exact(order.len()).map_err(|_| Error::Budget)?;
    let mut at = 0;
    let mut end = 0;
    while at < order.len() {
        work.charge(1, limits)?;
        let first = &records[order[at]];
        let mut winner = order[at];
        at += 1;
        while at < order.len() {
            work.charge(1, limits)?;
            let next = &records[order[at]];
            if next.raw != first.raw {
                break;
            }
            if prefer_semantic(records, winner, order[at], limits, work)? {
                winner = order[at];
            }
            at += 1;
        }
        if first.raw.start >= end {
            end = first.raw.end;
            selected.push(winner);
        }
    }
    Ok(selected)
}

fn cover(
    records: &[Candidate<'_>],
    order: &[usize],
    selected: &[usize],
    limits: Limits,
    work: &mut Work,
) -> Result<(), Error> {
    let mut first = 0;
    for &index in order {
        work.charge(1, limits)?;
        let raw = &records[index].raw;
        while first < selected.len() && records[selected[first]].raw.end <= raw.start {
            work.charge(1, limits)?;
            first += 1;
        }
        let mut end = raw.start;
        for &item in &selected[first..] {
            work.charge(1, limits)?;
            let retained = &records[item].raw;
            if retained.start > end {
                break;
            }
            end = end.max(retained.end);
            if end >= raw.end {
                break;
            }
        }
        if end < raw.end {
            return Err(Error::Coverage);
        }
    }
    Ok(())
}

fn replacement_bound(strategy: RedactionStrategy, category: Category<'_>) -> Result<usize, Error> {
    let label = category.label_bytes();
    match strategy {
        RedactionStrategy::Mask => Ok("[REDACTED]".len()),
        RedactionStrategy::Hash => Ok("[HASH:0000000000000000]".len()),
        RedactionStrategy::Drop => Ok(0),
        RedactionStrategy::TokenReplace => label
            .checked_add("[_]".len() + u32::MAX.ilog10() as usize + 1)
            .ok_or(Error::Budget),
    }
}

fn collect<'a>(
    source: &str,
    projection: &projection::Projection<'_>,
    matchers: &Matchers<'a>,
    limits: Limits,
    work: &RefCell<Work>,
) -> Result<Vec<Candidate<'a>>, Error> {
    let stream_count = matchers
        .categories
        .iter()
        .filter(|_| matchers.builtins)
        .try_fold(0usize, |sum, category| {
            sum.checked_add(streams(category, matchers.countries))
        })
        .and_then(|n| n.checked_add(matchers.custom.len()))
        .and_then(|n| n.checked_add(matchers.ner.len()))
        .and_then(|n| n.checked_add(matchers.external.len()))
        .ok_or(Error::Budget)?;
    let bound = source
        .len()
        .checked_add(projection.leaf.text.len())
        .and_then(|n| n.checked_add(2))
        .and_then(|n| n.checked_mul(stream_count))
        .ok_or(Error::Budget)?;
    let mut records = Vec::new();
    let mut capacity = 0;
    for decoded in [false, true] {
        let text = if decoded { &projection.leaf.text } else { source };
        matchers.scan(text, limits, work, &mut |hit, category| {
            if hit.start >= hit.end {
                return Ok(());
            }
            let mut budget = work.borrow_mut();
            let identity = hit.start..hit.end;
            if text.get(identity.clone()) != Some(hit.text) {
                return Err(Error::InvalidSource);
            }
            let raw = if decoded {
                let mapped = projection.map(identity.clone(), hit.text, limits, &mut budget)?;
                if mapped.semantic != identity {
                    return Err(Error::InvalidSource);
                }
                mapped.raw
            } else {
                identity.clone()
            };
            if source.get(raw.clone()).is_none() || u32::try_from(raw.end).is_err() {
                return Err(Error::InvalidSource);
            }
            push(
                &mut records,
                &mut capacity,
                Candidate {
                    raw,
                    identity,
                    decoded,
                    category,
                    detector: hit.detector,
                },
                bound,
                limits,
                &mut budget,
            )
        })?;
    }
    Ok(records)
}

fn reserve_replacement_data(
    source_len: usize,
    records: &[Candidate<'_>],
    selected: &[usize],
    strategy: RedactionStrategy,
    limits: Limits,
    budget: &mut Work,
) -> Result<usize, Error> {
    let mut output_bound = source_len;
    for &index in selected {
        budget.charge(1, limits)?;
        let item = &records[index];
        let replacement = replacement_bound(strategy, item.category)?;
        output_bound = output_bound.checked_add(replacement).ok_or(Error::Budget)?;
        let label = item.category.label_bytes();
        // Strategy token keys/labels and the audit token are copied only after coverage succeeds. ~keep
        let strings = replacement
            .checked_mul(3)
            .and_then(|n| label.checked_mul(5).and_then(|v| n.checked_add(v)))
            .and_then(|n| n.checked_add(item.identity.len()))
            .and_then(|n| n.checked_add("0123456789abcdef".len() * 4))
            .ok_or(Error::Budget)?;
        budget.reserve(strings, limits)?;
        budget.charge(strings, limits)?;
    }
    Ok(output_bound)
}

fn planned_rewrites(
    projection: &projection::Projection<'_>,
    records: &[Candidate<'_>],
    selected: &[usize],
    strategy: RedactionStrategy,
    limits: Limits,
    budget: &mut Work,
) -> Result<(Vec<Range<usize>>, usize), Error> {
    let count = selected.len();
    let drop_ranges = if matches!(strategy, RedactionStrategy::Drop) {
        projection.drop_ranges(selected.iter().map(|&index| records[index].raw.clone()), limits, budget)?
    } else {
        Vec::new()
    };
    let rewrite_count = if matches!(strategy, RedactionStrategy::Drop) {
        drop_ranges.len()
    } else {
        count
    };
    budget.reserve(
        rewrite_count
            .saturating_sub(count)
            .checked_mul(size_of::<(usize, usize, String)>())
            .ok_or(Error::Budget)?,
        limits,
    )?;
    Ok((drop_ranges, rewrite_count))
}

fn prepare<'a>(
    source: &str,
    matchers: &Matchers<'a>,
    security: &SecurityLimits,
    strategy: RedactionStrategy,
    work: &RefCell<Work>,
) -> Result<LiteralPlan, Error> {
    let limits = Limits {
        input: security.max_content_size,
        owned: security.max_content_size,
        operations: security.max_iterations,
    };
    let projection = projection::project(source, limits, security.max_nesting_depth, &mut work.borrow_mut())?;
    if projection.leaf.source != (0..source.len()) {
        return Err(Error::InvalidSource);
    }
    let records = collect(source, &projection, matchers, limits, work)?;
    let mut budget = work.borrow_mut();
    let order = ordered(&records, limits, &mut budget)?;
    let selected = selected(&records, &order, limits, &mut budget)?;
    cover(&records, &order, &selected, limits, &mut budget)?;
    semantic_coverage(&records, &selected, strategy, limits, &mut budget)?;
    let count = selected.len();
    u32::try_from(count).map_err(|_| Error::Budget)?;
    budget.reserve(
        count
            .checked_mul(
                size_of::<LiteralMatch>() + size_of::<(usize, usize, String)>() + size_of::<RedactionFinding>(),
            )
            .ok_or(Error::Budget)?,
        limits,
    )?;
    let (drop_ranges, rewrite_count) =
        planned_rewrites(&projection, &records, &selected, strategy, limits, &mut budget)?;
    let output_bound = reserve_replacement_data(source.len(), &records, &selected, strategy, limits, &mut budget)?;
    budget.charge(
        output_bound
            .checked_mul(rewrite_count)
            .and_then(|n| n.checked_add(source.len()))
            .ok_or(Error::Budget)?,
        limits,
    )?;
    budget.reserve(source.len().checked_add(output_bound).ok_or(Error::Budget)?, limits)?;
    let mut owned_source = String::new();
    owned_source
        .try_reserve_exact(source.len())
        .map_err(|_| Error::Budget)?;
    owned_source.push_str(source);
    let mut output = String::new();
    output.try_reserve_exact(output_bound).map_err(|_| Error::Budget)?;
    let (mut matches, mut replacements) = (Vec::new(), Vec::new());
    matches.try_reserve_exact(count).map_err(|_| Error::Budget)?;
    replacements
        .try_reserve_exact(rewrite_count)
        .map_err(|_| Error::Budget)?;
    replacements.extend(
        drop_ranges
            .into_iter()
            .map(|range| (range.start, range.end, String::new())),
    );
    for index in selected {
        budget.charge(1, limits)?;
        let item = &records[index];
        matches.push(LiteralMatch {
            raw: item.raw.clone(),
            identity: item.identity.clone(),
            decoded: item.decoded,
            category: item.category.owned(),
            detector: item.detector,
        });
    }
    Ok(LiteralPlan {
        source: owned_source,
        decoded: projection.leaf.text,
        matches,
        replacements,
        output,
    })
}

pub(in crate::text::redaction) fn plan(
    source: &str,
    matchers: Matchers<'_>,
    limits: &SecurityLimits,
    strategy: RedactionStrategy,
) -> crate::Result<LiteralPlan> {
    let work = RefCell::new(Work {
        entity_limit: Some(limits.max_entity_length),
        ..Default::default()
    });
    prepare(source, &matchers, limits, strategy, &work).map_err(|error| {
        let reason = match error {
            Error::Coverage => "coverage is incomplete",
            Error::Budget => work.borrow().failure.unwrap_or("requested helper capacity limit"),
            Error::Unsupported | Error::UnsupportedAtom => "unsupported syntax",
            _ => "invalid source mapping",
        };
        crate::XbergError::validation(format!("formatted literal Markdown redaction: {reason}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINES: usize = 10_000;

    /// `LINES` keyword paragraphs before a tax ID whose check digit is `check`.
    fn keyword_flood(check: char) -> String {
        format!("{}IdNr 6593821400{check}\n", "IdNr\n\n".repeat(LINES))
    }

    fn plan_tax_ids(source: &str, max_content_size: usize) -> (Result<usize, Error>, usize) {
        let categories = [PiiCategory::TaxId];
        let requested = HashSet::new();
        let matchers = Matchers {
            categories: &categories,
            countries: &[],
            requested: &requested,
            custom: &[],
            ner: &NerTerms::default(),
            external: &NerTerms::default(),
            builtins: true,
        };
        let security = SecurityLimits {
            max_content_size,
            ..SecurityLimits::default()
        };
        let work = RefCell::new(Work::default());
        let result =
            prepare(source, &matchers, &security, RedactionStrategy::Mask, &work).map(|plan| plan.matches.len());
        let reserved = work.borrow().reserved;
        (result, reserved)
    }

    #[test]
    fn builtin_label_bound_covers_its_label_and_keeps_the_prior_bound() {
        assert_eq!(PRIOR_BUILTIN_LABEL_BOUND, "date_of_birth".len());
        for category in crate::text::redaction::strategy::builtin_categories() {
            let label = serde_json::to_value(&category).expect("category serializes");
            let label = label.as_str().expect("built-in categories serialize as strings");
            assert_eq!(
                Category::Known(&category).label_bytes(),
                label.len().max(PRIOR_BUILTIN_LABEL_BOUND),
                "{label}"
            );
        }
        assert_eq!(Category::Known(&PiiCategory::Ssn).label_bytes(), 13);
        assert_eq!(Category::Known(&PiiCategory::HealthInsuranceId).label_bytes(), 19);
        assert_eq!(
            replacement_bound(RedactionStrategy::TokenReplace, Category::Known(&PiiCategory::Email)),
            Ok("[date_of_birth_4294967295]".len())
        );
        assert_eq!(
            Category::Known(&PiiCategory::Custom("employee".into())).label_bytes(),
            "employee".len()
        );
    }

    #[test]
    fn plan_reserves_the_rewritten_text_before_it_is_applied() {
        let source = "a@b.co and c@d.co";
        let categories = [PiiCategory::Email];
        let requested = HashSet::new();
        let matchers = Matchers {
            categories: &categories,
            countries: &[],
            requested: &requested,
            custom: &[],
            ner: &NerTerms::default(),
            external: &NerTerms::default(),
            builtins: true,
        };
        let work = RefCell::new(Work::default());
        let plan = prepare(
            source,
            &matchers,
            &SecurityLimits::default(),
            RedactionStrategy::Mask,
            &work,
        )
        .expect("plan succeeds");
        assert_eq!(plan.matches.len(), 2);
        assert!(plan.output.is_empty());
        let rewritten = "[REDACTED] and [REDACTED]".len();
        assert!(
            plan.output.capacity() >= rewritten,
            "{} < {rewritten}",
            plan.output.capacity()
        );
    }

    #[test]
    fn same_span_phone_and_tax_id_resolve_to_the_tax_id_as_on_the_plain_path() {
        let source = "Steuer-ID 65938214002";
        for active in [
            [PiiCategory::Phone, PiiCategory::TaxId],
            [PiiCategory::TaxId, PiiCategory::Phone],
        ] {
            let categories = crate::text::redaction::engine::ordered_categories(&active.into_iter().collect());
            let requested = HashSet::new();
            let matchers = Matchers {
                categories: &categories,
                countries: &[],
                requested: &requested,
                custom: &[],
                ner: &NerTerms::default(),
                external: &NerTerms::default(),
                builtins: true,
            };
            let work = RefCell::new(Work::default());
            let plan = prepare(
                source,
                &matchers,
                &SecurityLimits::default(),
                RedactionStrategy::Mask,
                &work,
            )
            .expect("plan succeeds");
            assert_eq!(
                plan.matches
                    .iter()
                    .map(|m| (m.raw.clone(), m.category.clone(), m.detector.map(|d| d.id)))
                    .collect::<Vec<_>>(),
                vec![(10..21, PiiCategory::TaxId, Some("de.tax_id"))]
            );
        }
    }

    #[test]
    fn keyword_flood_reserves_its_keyword_hits() {
        let (without, baseline) = plan_tax_ids(&keyword_flood('3'), SecurityLimits::default().max_content_size);
        assert_eq!(without, Ok(0));
        let (with, reserved) = plan_tax_ids(&keyword_flood('2'), SecurityLimits::default().max_content_size);
        assert_eq!(with, Ok(1));
        assert!(
            reserved - baseline >= LINES * size_of::<(usize, usize)>(),
            "{reserved} - {baseline}"
        );
    }

    #[test]
    fn keyword_flood_is_rejected_by_the_owned_budget() {
        let (_, baseline) = plan_tax_ids(&keyword_flood('3'), SecurityLimits::default().max_content_size);
        let limit = baseline + 64 * 1024;
        // Without a valid tax ID no keyword scratch is reserved, so the same limit suffices. ~keep
        assert_eq!(plan_tax_ids(&keyword_flood('3'), limit).0, Ok(0));
        let (result, _) = plan_tax_ids(&keyword_flood('2'), limit);
        assert_eq!(result, Err(Error::Budget));
    }
}
