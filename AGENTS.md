# AGENTS.md

## Project overview

`ssh-channels-hub` manages SSH port forwarding from TOML configuration.
See [architecture](docs/architecture.md) for session ownership and recovery,
and [workflows](docs/workflow.md) for CLI behavior.

## Technology and compatibility

- Maintain Rust 1.101 compatibility (edition 2024) and follow `rustfmt.toml`.
- Use `russh` for SSH, Tokio for async I/O, `clap` for the CLI, and `backon` for retries.
- Use structured `tracing` events with the existing `tracing-subscriber` setup.

## Architecture constraints

- Preserve session sharing in `src/service.rs`. The target, port, user,
  authentication and ProxyJump chain must match. Keep conflicting nonzero
  remote-forward ports in separate sessions.
- Isolate failures by route. A retryable failure may rebuild the shared session.
  A permanent channel failure should leave compatible siblings running when possible.
- Serialize SSH handshakes across the process to prevent reconnection storms.
- Use `AppError::is_retryable` to classify failures. Authentication and host-key
  failures require intervention and must not trigger automatic retries.
- Preserve configured backoff with jitter. `max_retries = 0` removes the retry count limit.
  Apply optional `max_total_delay_secs` to inner sleeps including jitter.
  After a finite cycle, continue recovery with jittered exponential backoff capped
  at 60 seconds before jitter. Reset both retry levels when a session succeeds.

## Implementation guidelines

- Define typed domain errors with `thiserror`. Use `anyhow` for application-level
  context and preserve typed errors until retry decisions are complete.
- Integrate spawned tasks with the existing `CancellationToken` shutdown path.
  Prefer bounded channels for backpressure and keep blocking work off Tokio workers.
- Use `std::sync::Mutex` for short, low-contention synchronous updates and Tokio
  locks when acquisition needs to be async. Release state locks before network I/O.

## Testing and verification

- Cover changed behavior and failure paths. For concurrency changes, test
  cancellation and route isolation where relevant. Prefer paused Tokio time
  for deterministic timeout and backoff tests.
- For Rust changes, run the checks from [CI](.github/workflows/build.yml).

```sh
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

## Documentation

- Keep `README.md` and `README-zh.md` in sync when user-facing behavior changes.
- Update `config.example.toml` and relevant files in `examples/` for configuration changes.
- Update affected architecture and workflow documentation when behavior changes.

## Git and pull requests

- Use Conventional Commits and open pull requests ready for review.
- After addressing review feedback, reply to each review thread with its
  resolution and post one summary comment on the pull request.
- After merge, switch to `main`, run `git pull --prune`, then delete the local
  development branch. Skip unsafe steps and report them if local changes,
  unmerged commits or another worktree would be affected.
