# ADR-0340: Fail-closed store mappers and portable archive validation

- Status: Accepted
- Date: 2026-12-26

## Context

SQLite rows and imported archives are persistence trust boundaries. A malformed
JSON value must not silently become an empty approval, policy, argv, checkpoint,
or evidence record. Portable templates also need a persistence-layer shape
check because bundle import can happen without the core template workflow.

## Decision

Critical stored JSON mappers return conversion errors with the field name when
decoding fails. Absent optional data remains optional; malformed present data is
not treated as absent. Bundle template records retain hash/metadata checks and
also receive bounded portable-text, duplicate-department, and tool-policy
validation before persistence. Manifest reads remain streaming with explicit
line and total byte caps.

## Consequences

Corrupt rows become visible errors instead of plausible empty values. Existing
database repair may require an explicit operator recovery path for damaged
records. Core remains responsible for the full target-aware template policy;
the store check is defense in depth for portable bundle persistence.
