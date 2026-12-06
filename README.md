# pixel-maze-backend

Rust backend for Maze AI: generates mazes, runs the game loop against the model
(llama-server, OpenAI-compatible), streams every step to the browser over SSE,
keeps history in MongoDB, and counts site visitors.

- Requirement: [`docs/requirement.md`](docs/requirement.md)
- Frontend guide (endpoints, SSE events, errors): [`docs/frontend-api.md`](docs/frontend-api.md)

## Run

```sh
cp .env.example .env        # fill MONGODB_URI, MONGODB_DB_NAME, API_KEY (openssl rand -hex 32)
LLM_MODE=mock cargo run     # built-in teacher instead of the model
cargo run --release         # LLM_MODE=http: needs llama-server on LLM_BASE_URL
```

All configuration is in [`.env.example`](.env.example). Every `/api/*` route needs
`API_KEY` (`X-API-Key` header, `Authorization: Bearer`, or `?api_key=` for SSE).
`/health` is public.

## Test

```sh
cargo test                           # unit, golden, generator, end-to-end (mock)
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

- `tests/golden.rs` compares every string the model sees, byte for byte, with the
  Python simulator (`fixtures/golden/`, made by `export_golden.py`). It also checks
  `prompts/system.txt` and `prompts/tools.json` against `_prompt.json`. If the
  training prompt changes, re-export the fixtures and copy the prompts again.
- `tests/e2e_mock.rs` plays full games over HTTP + SSE: event order, reconnect with
  `Last-Event-ID`, API key and state rules, both guard modes, and 20 games at once.
- `tests/live_model.rs` runs against a real llama-server and is skipped by plain `cargo test`
  (`LIVE_DIFFICULTY=hard` plays hard maps):

  ```sh
  cargo test --test live_model -- --ignored --nocapture --test-threads=1
  ```

  `LIVE_WALK=cell` plays through `/start-step` (the model decides every cell).
  It checks the server setup (alias, 2 slots, thinking off, prompt rendered as in
  training, prefix cache reused between turns), then plays `LIVE_GAMES` (default 4)
  games at once over HTTP + SSE. Every game must end with `exit` or `limit`, with no
  model errors and no format fallbacks, and the longest prompt must fit the slot.
  Uses `LLM_BASE_URL`, `LLM_MODEL` and `LLM_API_KEY` from the environment.

## Layout

```
prompts/        system.txt + tools.json (identical to training)
fixtures/golden Python "answer key" games
src/maze/       generator, MazeGame (walk, memory, stats), labels + guide, text, teacher
src/engine/     game loop, guard, event buffer, registry
src/llm/        LlmClient trait, HttpLlm (llama-server), MockLlm
src/http/       REST, SSE, health, visits, API key
src/store/      MongoDB documents and the background writer
```

## Deploy (VPS)

- Bind to `127.0.0.1:8080` behind Caddy or nginx. With nginx, the stream needs
  `proxy_buffering off;` on `/api/games/*/stream` (the backend also sends
  `X-Accel-Buffering: no`).
- Two systemd services, `maze-model` (llama-server `--jinja`, `-np` =
  `LLM_MAX_CONCURRENCY`) and `maze-api`. `maze-api` may start first: it polls the
  model's `/health` every 10 s and refuses new games while the model is down.
- On SIGTERM the server stops taking games, ends running ones with `interrupted`,
  flushes MongoDB, and exits within 10 s. Logs are JSON when not on a terminal.
