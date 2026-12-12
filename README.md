# pixel-maze-backend

Rust backend for Maze AI: generates mazes, runs the game loop against the model
(llama-server, OpenAI-compatible), streams every step to the browser over SSE,
keeps history in MongoDB, and counts site visitors. The farm module runs a living
farm the same way, with its own small model.

- Requirement: [`docs/requirement.md`](docs/requirement.md), farm:
  [`docs/farmai-requirement.md`](docs/farmai-requirement.md)
- Frontend guide (endpoints, SSE events, errors): [`docs/frontend-api.md`](docs/frontend-api.md),
  farm: [`docs/frontend-farm-api.md`](docs/frontend-farm-api.md)

## Run

```sh
cp .env.example .env        # fill MONGODB_URI, MONGODB_DB_NAME, API_KEY (openssl rand -hex 32)
LLM_MODE=mock FARM_LLM_MODE=mock cargo run   # built-in teachers instead of the models
cargo run --release         # needs llama-server on LLM_BASE_URL and FARM_LLM_BASE_URL
```

At start the server marks unfinished games in the database as `interrupted` and takes
over the farm `main`. Never point two running backends at the same database: use a
local MongoDB for development.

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
- `tests/golden_farm.rs` does the same for the farm: 7,258 routes and 350 farm states
  against `farm_env.py` / `farm_data.py` (`fixtures/golden_farm/`, made by
  `export_golden_farm.py`). `prompts/farm/spec.json` must be a byte copy of `farm_spec.json`.
- `tests/e2e_farm_mock.rs` runs farm days with the teacher and with a scripted model:
  deadline, wrong answers, pause, reconnect, restart, and 50 viewers plus 5 mazes at once.
- `tests/live_farm.rs` needs the farm model on port 4011:

  ```sh
  FARM_SAMPLE_PROMPT=../farm-lfm2.5/models/sample_prompt.txt \
    cargo test --test live_farm -- --ignored --nocapture --test-threads=1
  ```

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
prompts/farm/   farm_spec.json of the farm model
fixtures/       Python "answer keys": golden (games), golden_farm (routes and states)
src/maze/       generator, MazeGame (walk, memory, stats), labels + guide, text, teacher
src/farm/       map, routes, world, prompt, teacher, reading and checking answers
src/engine/     game loop, guard, event buffer, registry; farm_registry, farm_runner
src/llm/        LlmClient and ChatModel traits, HttpLlm (llama-server), MockLlm
src/http/       REST, SSE, health, visits, API key
src/store/      MongoDB documents and the background writer
```

## Deploy (VPS)

- Bind to `127.0.0.1:8080` behind Caddy or nginx. With nginx, the stream needs
  `proxy_buffering off;` on `/api/games/*/stream` and `/api/farms/*/stream` (the backend also sends
  `X-Accel-Buffering: no`).
- Two systemd services, `maze-model` (llama-server `--jinja`, `-np` =
  `LLM_MAX_CONCURRENCY`) and `maze-api`. `maze-api` may start first: it polls the
  model's `/health` every 10 s and refuses new games while the model is down. In a
  running game, a model that is down, failing or slower than `LLM_DECISION_DEADLINE_MS`
  is replaced by the teacher for that decision (`teacher_fallbacks` in the metrics log).
  The farm model is a third service on port 4011; while it is down the teacher decides.
- On SIGTERM the server stops taking games, ends running ones with `interrupted`,
  flushes MongoDB, and exits within 10 s. Logs are JSON when not on a terminal.
