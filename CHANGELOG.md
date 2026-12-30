# Changelog

All notable changes to this project are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres
to [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [1.0.0] - 2026-12-30

First release.

### Added

- `reader`, `writer` and `stream`, for the ones that give the same bytes.
- `pipe`, `reader_with` and `writer_with`, for the ones that change them.
- `Inner`, the connection of the tests, with pauses, small pieces and errors.
- `Report`, with the rules that are not kept, each one with its `Kind`.

[Unreleased]: https://github.com/fernandodilland/iocheck/compare/v1.0.0...HEAD
[1.0.0]: https://github.com/fernandodilland/iocheck/releases/tag/v1.0.0
