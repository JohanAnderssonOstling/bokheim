# Coding preferences

- In Rust, prefer `use` imports for repeated types, traits, and functions rather than repeatedly writing fully qualified `::` paths inline. Keep qualified paths where they clarify ambiguous names or platform-specific code, and follow the surrounding code style.
- Do not add code used only for tests.
- Do not run tests unless the user explicitly asks for them. Requests to implement, fix, optimize, or validate a change do not authorize tests; use non-test checks when appropriate.
- Always report the net change in production line count, excluding tests and generated code.

# Build storage

- Keep Rust build artifacts in the source checkout's `target/` directory. Do not create external build caches under `~/.cache` or other locations.
- Never fall back to SSHFS network mounts for source checkouts, build caches, compiler targets, temporary build files, or build outputs.
- If local storage is insufficient, report the constraint instead of relocating builds to SSHFS.

# Rust compilation

- Build and launch desktop applications in release mode; do not launch debug builds.
- For local development builds, use `--profile release-dev` (release optimization, no LTO). Reserve the full-LTO `release` profile for published releases.
- Run only one Rust compilation at a time. Before starting a Rust build, check, or test compilation, check for an existing Rust compilation and wait for it to finish. Do not start another compilation while one is running, even with a different target directory.
- Limit builds to 13 parallel jobs by default, including Cargo and the web optimizer. Do not increase this limit unless the user explicitly requests it.

# Linux compatibility

- Linux desktop and USB installer releases must target glibc 2.17, including every bundled executable and shared library. Keep the compatibility checks at 2.17; fix incompatible dependencies instead of raising the baseline.

# Crate placement

- Keep crates in `shared/` only when they are used by both server and client. Reuse among client applications belongs under `client/`.
