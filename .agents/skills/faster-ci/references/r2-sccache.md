# Remote compiler caching with Cloudflare R2 and `sccache`

When compiled dependencies or native package builds dominate CI time, or a repository keeps hitting GitHub's 10 GB cache eviction limit, a shared Cloudflare R2 bucket behind `sccache` solves both without per-ref cache fragmentation.

Use `ferdousbhai/setup-r2-sccache` (SHA-pinned) rather than third-party wrappers or hand-rolled downloads: it verifies SHA-256 on `mozilla/sccache`, isolates `AWS_*` credentials to `sccache --start-server`, sets 503/IO-error fallback flags, and isolates Arch Linux's `/usr` sysroot.

## 1. Choose pure R2 vs hybrid per job

Measured on `omacloud` and `icloud-for-omarchy`, replacing a working local `target/` cache with pure R2 `sccache` made everyday push checks *slower* (fetching hundreds of objects over HTTP and rerunning proc-macros, `build.rs`, and linking costs more than Cargo's local fingerprint skip). Split by job type:

- **Native package, release, and tag builds (`packages.yml`)**: **pure R2 `sccache` + tiny Cargo downloads cache (~20-40 MB)**.
  - Cache only `registry/index`, `registry/cache`, and `git/db` in `actions/cache`; drop multi-GB `target/` and `pacman/` caches.
  - Works on git tags (where GitHub's ref-scoped `actions/cache` cannot share across tags) and shares compiled Rust, C, C++, and Assembly objects across repositories.
- **Everyday check, test, and lint jobs (`check.yml`, `ci.yml`, `test.yml`)**: **hybrid**.
  1. Keep a trimmed `target/` cache (strip workspace crates and `incremental/` before saving) keyed on **third-party dependency versions + compiler/system-lib versions**, NOT the whole `Cargo.lock` (workspace version bumps in `Cargo.lock` otherwise spawn duplicate ~1 GB caches until GitHub evicts at 10 GB).
  2. Put `ferdousbhai/setup-r2-sccache` underneath so cold rebuilds (dependency or compiler bumps) hit R2 instead of recompiling everything from scratch.

## 2. One shared R2 bucket across repositories

Provision once with the `cf` CLI:

1. Create a bucket (for example `ci-sccache`) with lifecycle rules: abort incomplete multipart uploads after 1 day and expire objects after 30 days.
2. Create a bucket-scoped R2 S3 API token with read/write access limited to that single bucket.
3. Set repository variables `R2_SCCACHE_BUCKET`, `R2_SCCACHE_ENDPOINT` and secrets `R2_SCCACHE_ACCESS_KEY_ID`, `R2_SCCACHE_SECRET_ACCESS_KEY` on each repo.
4. Keep `key-prefix: v1/` shared across repositories so common crates (`libc`, `syn`, `tokio`, `gtk4`, `aws-lc-sys`) reuse artifacts across repos.

## 3. Wiring patterns

**Host runner or container job (`check.yml`, `ci.yml`, `test.yml`)**:

```yaml
- name: Set up R2 sccache
  if: ${{ vars.R2_SCCACHE_BUCKET != '' }}
  uses: ferdousbhai/setup-r2-sccache@<40-char-sha> # v1
  with:
    bucket: ${{ vars.R2_SCCACHE_BUCKET }}
    endpoint: ${{ vars.R2_SCCACHE_ENDPOINT }}
    access-key-id: ${{ secrets.R2_SCCACHE_ACCESS_KEY_ID }}
    secret-access-key: ${{ secrets.R2_SCCACHE_SECRET_ACCESS_KEY }}
    # run-as: builder          # inside root container jobs that drop to a build user
    # cmake-launcher: true     # when the build compiles C/C++ with CMake
```

Place this step *after* installing `rustc` (so Arch sysroot detection sees `/usr/bin/rustc`) and *after* creating any `run-as` user. Never export `AWS_ACCESS_KEY_ID` or `AWS_SECRET_ACCESS_KEY` to `$GITHUB_ENV`: `build.rs` scripts and S3 integration tests must never see R2 credentials.

**Nested Docker / `arch-chroot` package builds (`packages.yml`)**:

1. On the host runner, call `ferdousbhai/setup-r2-sccache` with `start-server: false` (installs the static musl binary, exports `SCCACHE_*`, and suppresses empty host post-step stats).
2. Bind-mount `$RUSTC_WRAPPER` read-only at `/usr/local/bin/sccache` inside the container or chroot and forward `SCCACHE_*` + `AWS_*`.
3. Inside the disposable root, before `makepkg`:
   - Use a **fixed build path** (for example `/tmp/<repo>-build`), never random `mktemp -d`, whenever `PKGBUILD` passes `--remap-path-prefix=$srcdir=...` or `--remap-path-prefix=$_root=...`.
   - Isolate Arch's `/usr` sysroot into `/tmp/rust-sysroot` (see `scripts/isolate-arch-rust-sysroot.sh` in `setup-r2-sccache`) and export `RUSTC=/tmp/rust-sysroot/bin/rustc`.
   - Start `sccache --start-server || true` as the build user, immediately `unset AWS_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY`, export `RUSTC_WRAPPER`, `CARGO_INCREMENTAL=0`, and `SCCACHE_IGNORE_SERVER_IO_ERROR=1` (plus `CMAKE_C_COMPILER_LAUNCHER` / `CMAKE_CXX_COMPILER_LAUNCHER` if building C/C++).
   - Print `--show-stats` and run `--stop-server` in an `EXIT` trap.

## 4. Traps that silently give 0% hits on a green build

Always inspect `sccache --show-stats` on a **second (warm)** run; a green build proves nothing about caching.

- **Arch Linux `/usr/lib` hashing bug (`sccache` `src/compiler/rust.rs`)**: `sccache` hashes every `*.so` in `$(rustc --print=sysroot)/lib`. Because Arch installs `rustc` in `/usr`, `sccache` hashes all of `/usr/lib/*.so`; any daily update to an unrelated package (`librsvg`, `mesa`, `webkitgtk`, etc.) wipes 100% of the Rust cache while C/C++ still hits 100%, and different `makedepends` block cross-repo sharing. Isolating `/tmp/rust-sysroot` with only `rustlib` + `librustc_driver-*.so` + `libstd-*.so` + `libLLVM*.so` fixes both while still invalidating soundly when `rust` or `llvm-libs` updates.
- **Random build directories + `--remap-path-prefix`**: `sccache` hashes `RUSTFLAGS`. A random `mktemp -d` inside `--remap-path-prefix` changes `RUSTFLAGS` every run (0% Rust hits).
- **Appending `RUSTFLAGS` twice in one `makepkg` shell**: `makepkg` runs `build()` and `check()` in the same shell. Unconditional `export RUSTFLAGS="$RUSTFLAGS --remap-path-prefix=..."` in both functions changes `RUSTFLAGS` between `build()` and `check()`, forcing Cargo to recompile every crate a second time in the same job. Guard with an idempotent check or capture `_rustflags=${RUSTFLAGS:-}` once at top level.
- **Transient R2 503 failing CI**: without `SCCACHE_SKIP_CACHE_CHECK=1` and `SCCACHE_IGNORE_SERVER_IO_ERROR=1`, a brief R2 503 aborts compilation instead of falling back locally.
- **Lockfile key churn**: `hashFiles('Cargo.lock')` changes whenever a workspace crate bumps its own version in `Cargo.lock`. Hash only packages with `"source"` in `Cargo.lock` (third-party crates) for the `actions/cache` key.
