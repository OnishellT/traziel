# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed

- Import an existing profile in **Settings → General → Import profile**. Traziel keeps the original data intact.
- An engineering run is delivered only when every requirement has its evidence. The chat, the board and the review show the same state, what is missing and how to solve it.

### Fixed

- The first note of an empty list can be added with **+**.
- Searching in files shows its results in the side panel.
- An engineering run no longer stays in progress with nothing running when a ticket changes after another one that depends on it was verified.
- A stopped engineering run counts its unfinished tickets.

[Unreleased]: https://github.com/OnishellT/traziel/commits/main
