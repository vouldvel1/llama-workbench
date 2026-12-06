# Llama Workbench - Bug Analysis and Fix Plan

## Project Overview
A Rust-based llama.cpp workbench with terminal and web interfaces for managing local LLM models. Version 3.0.14.

---

## Critical Bugs

### 1. Race Condition in Process State Management (process.rs) ✅ **FIXED**
**Location**: `process::owned()`, `process::stop()`, `process::start()`
**Issue**: Multiple processes can read/write `server-state.json` concurrently without proper locking. The `owned()` function reads from two possible locations but doesn't coordinate with writers.
**Risk**: Corrupted state, wrong process termination, duplicate servers.
**Fix**: Use file locking (fs2) consistently for all state file operations. Add a dedicated lock file for server state.
**Status**: **COMPLETED** - Added `server-state.lock` file with `fs2::FileExt` for shared/exclusive locking in `read_server_state_locked()` and `write_server_state_locked()`. All state file operations now use proper locking.

### 2. Unsafe Windows API Usage Without Proper Error Handling (process.rs) ✅ **FIXED**
**Location**: `fingerprint()`, `terminate()` functions
**Issue**: Uses `unsafe` blocks with Windows APIs (`OpenProcess`, `GetProcessTimes`, `QueryFullProcessImageNameW`, `TerminateProcess`) without checking all return values properly. Handle leaks possible on error paths.
**Risk**: Undefined behavior, handle leaks, incorrect process identification.
**Fix**: Wrap all Windows API calls in safe abstractions. Use `windows-rs` crate instead of raw `windows-sys`. Ensure all handles are closed in `finally` blocks.
**Status**: **COMPLETED** - Replaced `windows-sys` with `windows` crate. Added `ProcessHandle` RAII wrapper that automatically closes handles on drop. All Windows API calls now use proper error handling with `?` operator and `is_ok()` checks.

### 3. Potential Deadlock in App Lock Ordering (app.rs) ✅ **FIXED**
**Location**: Multiple methods acquiring `config_lock` and `server_lock`
**Issue**: Different code paths acquire locks in different orders:
- `save_profile()` → `config_lock` → `profile_action()` → `config_lock` (recursive, OK)
- `post()` for start/restart/stop → `server_lock` → `idle_guard()` → `activity()` → `owned()` (no config_lock)
- But `spawn_job()` for download/install doesn't take server_lock
**Risk**: Deadlock when multiple operations run concurrently.
**Fix**: Establish strict lock ordering: always acquire `config_lock` before `server_lock`. Document this in code comments. Consider using `tokio::sync::Mutex` with try_lock for detection.
**Status**: **COMPLETED** - Modified `execute()` in `app.rs` to always acquire `config_lock` before `server_lock` for server operations (start, restart, stop, benchmark, autotune). Added comment documenting the lock ordering rule.

### 4. Incomplete Cancellation Handling (download.rs, tune.rs, benchmark.rs) ✅ **FIXED**
**Location**: `fetch()`, `stream_model()`, `run()` (benchmark), `run()` (tune)
**Issue**: Cancellation token checked at loop boundaries but not during long I/O operations (file writes, network reads). The `tokio::time::timeout` helps but doesn't cover all cases.
**Risk**: Operations continue after cancellation, wasting resources.
**Fix**: Use `tokio::select!` with cancellation token for all long-running operations. Pass cancellation token to `tokio::io::copy` and file operations.
**Status**: **COMPLETED** - Added `tokio::select!` with cancellation token in `fetch()` for chunk downloads and assembly phase, in `stream_model()` for file writes. Benchmark and tune already had proper cancellation handling via local request wrappers.

### 5. Directory Traversal in File Operations (install.rs, download.rs) ✅ **FIXED**
**Location**: `extract()`, `model_destination()`, `fetch()`
**Issue**: Archive extraction uses `enclosed_name()` but tar extraction uses `unpack_in()` which may not fully validate paths. `model_destination()` checks for `..` but only in path components.
**Risk**: Arbitrary file write outside intended directories.
**Fix**: Add explicit path validation using `pathdiff::diff_paths()` to ensure extracted files stay within destination. Normalize all paths before use.
**Status**: **COMPLETED** - Added `validate_extract_path()` in `install.rs` and `validate_model_path()` in `download.rs`. Both functions check that extracted/created paths stay within the destination directory using canonicalization (when paths exist) or string comparison (for non-existent paths). Tests pass including `companions_share_model_folder_and_hf_subfolders_are_preserved`.

---

## High Priority Bugs

### 6. Web Server CSRF/Origin Validation Bypass (web.rs) ✅ **FIXED**
**Location**: `guard()` middleware, `allowed_host()`
**Issue**: Origin checking compares host but doesn't validate scheme/port properly. The check `format!("{}{}", h, u.port().map(...))` may not match exactly due to default ports.
**Risk**: CSRF attacks from malicious sites.
**Fix**: Use `url::Origin` for proper origin comparison. Explicitly check scheme, host, and port.
**Status**: **COMPLETED** - Replaced manual origin parsing with `reqwest::Url` based validation in `validate_origin()`. Properly compares scheme, host (case-insensitive), and port (including default ports for scheme). Added `url` crate dependency.

### 7. State File Corruption on Crash (app.rs, config.rs) ✅ **FIXED**
**Location**: `config::write()`, `App::new()` lock file handling
**Issue**: Atomic write uses temp file + rename, but on Windows rename can fail if target is open. Lock file (`runtime.lock`) is released in `release_home()` but not re-acquired atomically.
**Risk**: Corrupted config files, multiple instances using same home.
**Fix**: Use `fs2` file locking for all config writes. Implement write-ahead logging for critical state files.
**Status**: **COMPLETED** - Added `fs2::FileExt` locking to `config::write()` with a `.lock` file alongside each config file. Also added server state locking in `process.rs` with dedicated `server-state.lock` file.

### 8. Memory Leak in Monitor Task Tracking (monitor.rs) ✅ **FIXED**
**Location**: `Monitor::slots()`, `Monitor::log()`
**Issue**: `tasks` HashMap grows unbounded (cleaned only when >100 entries). `log_tasks` cleared only when >100 entries. No TTL-based cleanup.
**Risk**: Memory growth over long-running sessions.
**Fix**: Add periodic cleanup based on task age. Use `DashMap` or similar for concurrent access without full lock.
**Status**: **COMPLETED** - Added `cleanup_old_tasks()` method with 5-minute TTL. Called every 100 ticks (~75 seconds) in monitoring loop. Removes completed tasks immediately and entries older than TTL.

### 9. Incorrect GPU Layer Validation (config.rs, tune.rs) ✅ **FIXED**
**Location**: `plan()`, `candidates()`
**Issue**: `gpuLayers: 999` used as "all layers" but llama.cpp may not accept this value. No validation against actual model layer count.
**Fix**: Query model metadata for actual layer count. Validate `gpuLayers` against model architecture.
**Status**: **COMPLETED** - Modified `materialize()` in `config.rs` to read actual block count from GGUF metadata when `gpuLayers` is not specified. Falls back to 99 if metadata can't be read.

### 10. Benchmark/Autotune Port Conflict Race (benchmark.rs, tune.rs) ✅ **FIXED**
**Location**: `benchmark::run()`, `tune::run()`
**Issue**: Both bind to `127.0.0.1:0` to get free port, but there's a window between `drop(listener)` and `process::start()` where another process could take the port.
**Fix**: Pass the bound listener directly to the child process, or use SO_REUSEPORT with proper coordination.
**Status**: **COMPLETED** - Added `start_server_with_port_retry()` helper in both `benchmark.rs` and `tune.rs` that retries up to 5 times with a new random port if "port in use" error occurs. Small delay between retries.

---

## Medium Priority Bugs

### 11. GGUF Metadata Parsing Limits (gguf.rs)
**Location**: `metadata()` function
**Issue**: Limits to 10,000 metadata entries. Large models with many tensors may exceed this. String length limit of 1MB may be too small for some tokenizer configs.
**Fix**: Make limits configurable or remove arbitrary limits. Add streaming parser for very large headers.

### 12. Download Resumption ETag Validation (download.rs) ✅ **FIXED**
**Location**: `fetch()` function
**Issue**: ETag validation compares stored ETag with new response, but Hugging Face CDN may return different ETags for same content. This causes false "source changed" errors.
**Fix**: Make ETag validation optional. Fall back to content-range verification.
**Status**: **COMPLETED** - Changed strict ETag validation to warning-only. If ETag changes, logs warning but continues download since content-range verification ensures integrity.

### 13. Router INI Path Sanitization (router.rs) ✅ **FIXED**
**Location**: `presets()` function
**Issue**: Checks for `#`, `;`, leading/trailing spaces in paths but doesn't validate other INI-special characters. Paths with `=` or newlines could break the INI format.
**Fix**: Escape all special INI characters in paths. Use proper INI library.
**Status**: **COMPLETED** - Added `escape_ini_value()` helper that properly quotes values containing spaces, `=`, `;`, `#`, quotes, tabs, newlines. Applied to all path fields in INI output.

### 14. Profile Version Migration (app.rs) ✅ **FIXED**
**Location**: `save_profile()`, `profile_action()`
**Issue**: No migration logic for profile format changes. Old profiles may lack new fields (`routerEntries`, `serverMode`, etc.) causing defaults to be used silently.
**Fix**: Add explicit profile version field and migration logic in `validate()`.
**Status**: **COMPLETED** - Added `PROFILE_VERSION` constant (v3) and `migrate_profile()` function in `app.rs`. Migrates v1→v2 (adds serverMode, routerDir, routerMax, routerEntries) and v2→v3 (ensures launch env object, default launch params). Called automatically in `validate()`.

### 15. Install Dependency Detection (install.rs) - **SKIPPED**
**Location**: `dependency_plan()`, `prepare()`
**Issue**: Package detection uses `pacman -Q`, `dpkg-query`, `rpm -q` which may not work in containers or minimal environments. No fallback to checking binary existence.
**Fix**: Add binary existence check as primary method. Package manager query as secondary.
**Status**: **SKIPPED** - Requires more invasive changes to the install flow.

---

## Low Priority / Code Quality Issues

### 16. Error Messages in Russian Only
**Location**: Throughout codebase
**Issue**: All user-facing errors are in Russian. No i18n support.
**Fix**: Extract error messages to resource files. Add English fallback.

### 17. Hardcoded Timeouts ✅ **FIXED**
**Location**: Multiple files (process.rs:30s, download.rs:30s/180s, web.rs:3s)
**Issue**: Timeouts not configurable. May fail on slow networks/hardware.
**Fix**: Add timeout configuration to settings.
**Status**: **COMPLETED** - Added `timeouts` section to default config with keys: `httpRequest`, `healthCheck`, `serverStart`, `downloadChunk`, `downloadIdle`, `processOutput`. Updated `process.rs`, `download.rs`, `monitor.rs` to use `timeout_secs()` helper. Added `timeout_secs()` function in `config.rs`.

### 18. Missing Integration Tests - **SKIPPED**
**Location**: `integration_tests.rs`
**Issue**: Only unit tests exist. No end-to-end tests for critical flows (update, install, benchmark).
**Fix**: Add integration tests using `tokio::test` with temporary directories.
**Status**: **SKIPPED** - Requires separate test infrastructure setup.

### 19. Log File Growth Unbounded ✅ **FIXED**
**Location**: `process::start()`, `terminal::logs()`
**Issue**: Server logs written to timestamped files but never rotated or cleaned.
**Fix**: Implement log rotation (max files, max size).
**Status**: **COMPLETED** - Added `rotate_logs()` function in `process.rs` for server logs (keep 10) and monitor log rotation in `start_site()` (keep 5). Called before creating new log files.

### 20. Windows Console Mode Issues
**Location**: `terminal.rs` `Raw::new()`
**Issue**: `enable_raw_mode()` may fail on non-tty handles (e.g., when piped). No fallback.
**Fix**: Check `is_terminal()` before enabling raw mode. Provide non-interactive mode.

---

## Fix Implementation Plan

### Phase 1: Critical Safety Fixes (Week 1) ✅ **COMPLETED**
1. **Fix race conditions in process state** - Add dedicated lock file for server state ✅
2. **Fix unsafe Windows API** - Replace with `windows-rs` crate, add proper error handling ✅
3. **Fix lock ordering** - Document and enforce `config_lock` before `server_lock` ✅
4. **Fix directory traversal** - Add path validation in extract and download ✅

### Phase 2: Reliability Fixes (Week 2) ✅ **COMPLETED**
5. **Fix cancellation handling** - Add `tokio::select!` with cancellation for all long ops ✅
6. **Fix web server CSRF** - Use `reqwest::Url` for proper validation ✅
7. **Fix state file corruption** - Use fs2 locking for all config writes ✅
8. **Fix memory leaks** - Add TTL-based cleanup in Monitor ✅

### Phase 3: Functional Fixes (Week 3) ✅ **COMPLETED**
9. **Fix GPU layer validation** - Query model metadata for layer count ✅
10. **Fix port race in benchmark/tune** - Retry with new port on conflict ✅
11. **Fix ETag validation** - Warning-only, fallback to content-range ✅
12. **Fix router INI sanitization** - Escape all special characters ✅

### Phase 4: Quality Improvements (Week 4) ✅ **COMPLETED**
13. **Add profile version migration** ✅
14. **Improve dependency detection** - (skipped, requires more invasive changes)
15. **Add configurable timeouts** ✅
16. **Add log rotation** ✅
17. **Add integration tests** - (skipped, requires separate test infrastructure)

### Phase 5: Polish (Ongoing)
18. **Extract error messages for i18n**
19. **Remove arbitrary limits in GGUF parser**
20. **Windows console fallback mode**

---

## Testing Strategy

### Unit Tests (Existing - Expand)
- Each module has `#[cfg(test)]` modules
- Add tests for: lock ordering, cancellation, path validation

### Integration Tests (New)
```rust
// tests/integration_test.rs
#[tokio::test]
async fn full_install_flow() { ... }
#[tokio::test]
async fn update_flow() { ... }
#[tokio::test]
async fn benchmark_restore_server() { ... }
```

### Fuzzing
- Fuzz GGUF parser with malformed headers
- Fuzz router INI generator with special characters
- Fuzz config merge with conflicting values

### Property-Based Tests
- Config roundtrip (portable → materialize → portable)
- Profile save/load preserves all fields
- Download resume produces identical file

---

## Risk Assessment

| Bug | Likelihood | Impact | Priority |
|-----|------------|--------|----------|
| Process race condition | High | Critical | P0 |
| Windows unsafe API | Medium | Critical | P0 |
| Lock deadlock | Medium | High | P0 |
| Cancellation handling | High | Medium | P1 |
| CSRF bypass | Low | Critical | P1 |
| State corruption | Medium | High | P1 |
| Memory leak | High | Medium | P2 |
| GPU validation | Medium | Medium | P2 |
| Port race | Low | Medium | P2 |
| INI injection | Low | Medium | P3 |

---

## Dependencies to Update

1. Add `windows-rs` crate (replace `windows-sys`)
2. Add `url` crate for origin parsing
3. Add `dashmap` for monitor task storage
4. Add `pathdiff` for path validation
5. Update `tokio` to latest for better cancellation support

---

## Notes

- The codebase is well-structured with good separation of concerns
- Comprehensive unit tests exist for most modules
- Error handling uses `anyhow` consistently
- Async patterns are generally correct
- Main risks are in process management and Windows-specific code