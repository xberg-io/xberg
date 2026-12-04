---
status: accepted
date: 2026-12-04
decision-makers: ["Na'aman Hirschfeld"]
consulted: []
informed: []
---

# Detect national identifiers with generic PII categories and clean-room validators

## Context and Problem Statement

The redaction pattern engine covered emails, phones, cards, IBANs and the US SSN,
but no other country's identifiers, so documents in other languages kept their tax,
social security, health insurance, identity card and passport numbers. Detecting
them reliably needs each identifier's check digit, and there are well over a
hundred identifiers worldwide. How should xberg name these identifiers in its
public API, and where should their validation come from? (xberg-io/xberg#3720)

## Decision Drivers

* The public API changes once, in the first phase; later countries add detectors only.
* `PiiCategory` is bound through alef, whose FFI ordinals are positional, so
  variants may only be appended.
* Few false positives: redacted text is shown to people, and a digit run that is
  not PII but gets masked damages the document.
* Validation code must be under a licence and provenance we can ship in every
  binding, maintained at our pace.
* Pure Rust, no network, works on WebAssembly.

## Considered Options

* Generic categories with a countries filter and clean-room validators.
* One variant per country and identifier.
* Depend on a third-party validation crate.
* Port an existing validation library.
* Leave national identifiers to an external inspection engine.

## Decision Outcome

Chosen option: "Generic categories with a countries filter and clean-room
validators", because it keeps the API stable while countries are added, keeps the
enum small enough for every binding, and gives us validators whose provenance and
licence are our own: each is implemented from the issuing authority's published
specification.

Eight categories are appended after `Custom`: `national_id`, `tax_id`,
`social_security_id`, `health_insurance_id`, `identity_document`,
`passport_number`, `driver_license` and `vat_id`. They are opt-in and never part
of the default category set. `RedactionConfig.countries` takes ISO 3166-1 alpha-2
codes (`UK` read as `GB`, `EL` as `GR`); a code with no detectors is a validation
error. `RedactionFinding` and `PatternMatch` carry `country` and `identifier`
(`"de.tax_id"`).

`text/redaction/patterns/national/` holds a detector table per country: a
candidate regex, a validator, a category, a tier and keywords. A strong detector
fires alone; a contextual detector, for formats random text passes too often,
needs a keyword within 48 bytes before the candidate or within 48 bytes after it on the same line.
When detectors validate the same span, one with a matched keyword wins, then the
first country in `countries`, then registry order. Validators live in
`national/validate/`, shared check-digit algorithms in `checksum.rs`, and each
validator's doc comment cites the specification it implements. Test vectors are
official specimens where an authority publishes them, otherwise numbers whose
check digits our own validators computed; never real people's numbers.

Phase 1 ships Germany: Steuer-IdNr (BZSt), Rentenversicherungsnummer (DRV),
Krankenversichertennummer (GKV-Spitzenverband), Personalausweis and Reisepass
numbers (ICAO 9303). Later phases add countries without public API changes.

### Consequences

* Good, because adding a country touches one detector table and its validators,
  not the public API or the bindings.
* Good, because the validation code has a single, documented provenance: the
  issuing authority's specification.
* Good, because the national categories are opt-in, so the defaults are
  unchanged. A configuration that already named one of the eight new wire
  names (`tax_id`, ...) as a custom category now selects the built-in category
  instead.
* Bad, because every validator is ours to write, test and maintain, and a misread
  specification is our defect; each needs specimen or computed test vectors.
* Bad, because appending variants breaks exhaustive matches on `PiiCategory` in
  Rust and the bindings, and the new struct fields break Rust struct literals
  without `..Default::default()`.
* Bad, because a contextual identifier written far from its label is missed; the
  keyword window trades recall for precision.

### Confirmation

Each detector has unit tests in its country file with exact spans, country and
identifier for compact, grouped and in-sentence forms, plus negatives for a wrong
check digit, a longer digit run and, for contextual detectors, the same number
with and without a keyword. `builtin_label_bound_covers_its_label_and_keeps_the_prior_bound`
and `builtin_labels_round_trip_through_the_wire_name` cover every variant, and
`national_categories_are_absent_from_the_default_set` keeps them opt-in.

## Pros and Cons of the Options

### Generic categories with a countries filter and clean-room validators

* Good, because the API is fixed after phase 1 and a caller asks for "tax IDs"
  once; findings carry `country` and `identifier` to say which country fired.
* Good, because provenance and licence are unambiguous and fixes ship with xberg.
* Bad, because each country costs implementation and test effort.

### One variant per country and identifier

* Good, because the category alone names the identifier.
* Bad, because the enum grows by hundreds of variants, each a binding change, and
  a caller must list every country's variant to redact one kind of number.

### Depend on a third-party validation crate

* Good, because many identifiers would be available at once.
* Bad, because the candidate is young, largely AI-written and has a single
  maintainer, so its correctness and continuity are not established.

### Port an existing validation library

* Good, because mature libraries cover most identifiers.
* Bad, because their licences do not fit every binding we ship, and a port drifts
  from its upstream and becomes ours to maintain anyway.

### Leave national identifiers to an external inspection engine

* Good, because xberg writes no validators.
* Bad, because callers must run and operate a second engine, often a networked
  one, for basic PII coverage.

## More Information

* ICAO Doc 9303, Part 3, section 4.9 (check digits in the machine-readable zone).
* ISO/IEC 7064:2003, MOD 11,10.
* BZSt/ELSTER, "Prüfung der Steuer- und Steueridentifikationsnummer" (tax identification number check and examples).
* Verordnung über die Versicherungsnummer (VKVV) § 2 and Anlage (pension insurance number structure, check digit and area numbers).
* GKV-Spitzenverband, Richtlinie nach § 290 Abs. 2 SGB V and its Anlage 1 (health insurance number structure, exclusions and check digit).
* Personalausweisverordnung Anlage 1 and Passverordnung Anlage 2 (identity card and passport specimens).
