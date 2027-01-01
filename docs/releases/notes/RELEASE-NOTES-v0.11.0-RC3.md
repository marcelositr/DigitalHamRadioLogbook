# Digital Ham Radio Logbook v0.11.0-RC3

## Status

`v0.11.0-RC3` is the third public release candidate for the v0.11 line. It
closes the 42-finding deep audit of 2026-12-31 (six correction phases).
It is **not** the stable 0.11.0: known reservations from the audit phases
remain (documented in the changelog) and real-world use of this candidate
has not happened yet, so the stable promotion waits for that evidence.

## Changes since RC2

- Recovery/integrity: inconsistent QSOs are quarantined and flagged instead
  of breaking startup, listing and export; schema fingerprint rejects forged
  backups with a named reason; rotating snapshots, assisted restore,
  single-instance lock, FAT/exFAT-safe backup publishing.
- Dependencies: lock free of known vulnerabilities (`cargo audit`: 0),
  rusqlite 0.44, rfd 0.18, Slint 1.19, Dependabot tamed (monthly, grouped
  minor/patch, limit 2).
- ADIF/domain: 64 MiB / 200k-QSO import caps, Latin-1/UTF-16 transcoding
  with warning, canonical QSO validation, YSF/D-STAR aliases, submode and
  QSO end preserved, tolerant duplicate detection with non-destructive merge.
- UI/concurrency: import/export/backup/health run on a worker thread with
  busy state and cooperative cancellation; startup failure window; corrupt
  config quarantined with defaults and warning; optimistic-concurrency edits.
- Gates/release: audit hard floor (vulnerabilities, unsound and yanked fail;
  unmaintained reported), scheduled fuzzing with versioned seed corpus,
  release only from `main`/tag with environment approval, exact-version
  release-notes validation, build attestation and SBOM, no build cache in
  the release job, normalized deb/AppImage timestamps, `Depends` from
  `dpkg-shlibdeps`.

## Compatibility

- SQLite schema remains version 7; no new migration.
- ADIF import is stricter: oversized files, non-regular files and
  future-major `ADIF_VER` are refused with guidance instead of being
  partially imported.
- RC1/RC2 remain immutable historical prereleases; their tags must not move.

## Security note

`cargo audit` reports 0 vulnerabilities on the root lock. Informational
`unmaintained` advisories in transitive crates are tracked in issue #10 and
reported by the security gate without being hidden.

## Publication gate

Tag and GitHub Pre-release are created by the maintainer only, from the
exact approved commit, after the release workflow artifact is validated.
RC3 is an evaluation candidate, not a declaration that v0.11.0 stable or
1.0.0 is ready.
