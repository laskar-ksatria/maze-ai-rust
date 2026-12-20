# pixel-maze-backend

Rust backend for Maze AI: generates mazes, runs the game loop against the model
(llama-server, OpenAI-compatible), streams every step to the browser over SSE,
keeps history in MongoDB, and counts site visitors. The farm module runs a living
farm the same way, with its own small model. The post module (Tukang Pos) sorts
messages of visitors into spam and ham on one belt everybody watches.

- Requirement: [`docs/requirement.md`](docs/requirement.md), farm:
  [`docs/farmai-requirement.md`](docs/farmai-requirement.md), post:
  [`maze-rust-backend-requirements-v3-tukang-pos.md`](maze-rust-backend-requirements-v3-tukang-pos.md)
- Frontend guide (endpoints, SSE events, errors): [`docs/frontend-api.md`](docs/frontend-api.md),
  farm: [`docs/frontend-farm-api.md`](docs/frontend-farm-api.md),
  post: [`docs/frontend-post-api.md`](docs/frontend-post-api.md)

## Run

```sh
cp .env.example .env        # fill MONGODB_URI, MONGODB_DB_NAME, API_KEY (openssl rand -hex 32)
LLM_MODE=mock FARM_LLM_MODE=mock POST_LLM_MODE=mock cargo run   # without the models
cargo run --release         # needs llama-server on LLM_BASE_URL, FARM_LLM_BASE_URL and POST_LLM_BASE_URL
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
- `tests/golden_post.rs` compares the post with `spam_data.py` (`fixtures/golden_post/`,
  made by `export_golden_spam.py`). `prompts/post/spec.json` must be a byte copy of
  `spam_spec.json`. When the model was trained again:

  ```sh
  cp ../spam-gemma3-270m/models/spam_spec.json prompts/post/spec.json
  SPAM_DATA_DIR=../spam-gemma3-270m/models python3 tukang-pos-files/export_golden_spam.py
  cp tukang-pos-files/golden_spam.json fixtures/golden_post/
  ```
- `tests/e2e_post_mock.rs` runs the belt with the word rules and with a scripted model:
  order, prefetch, deadline, pause, limits, cancelling, purge, and one call for 50 viewers.
  `tests/post_log.rs` checks that no text or name of a visitor reaches the log, even at `trace`.
- `tests/live_post.rs` needs the spam model on port 4012 and checks it against the
  requirement (90% of the random messages right):

  ```sh
  cargo test --test live_post -- --ignored --nocapture --test-threads=1
  ```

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
prompts/post/   spam_spec.json of the spam model
data/post/      random messages for the belt, with their answer key
fixtures/       Python "answer keys": golden (games), golden_farm (routes and states), golden_post
src/maze/       generator, MazeGame (walk, memory, stats), labels + guide, text, teacher
src/farm/       map, routes, world, prompt, teacher, reading and checking answers
src/post/       the belt, queue, random messages, prompt, reading answers, word rules (no database)
src/engine/     game loop, guard, event buffer, registry; farm_registry, farm_runner
src/llm/        LlmClient, ChatModel and LabelModel traits, HttpLlm (llama-server), MockLlm
src/http/       REST, SSE, health, visits, API key
src/store/      MongoDB documents and the background writer
```

## Deploy (VPS)

Adding the post to a running server, step by step: [`docs/deployment-tukang-pos.md`](docs/deployment-tukang-pos.md).

- Bind to `127.0.0.1:8080` behind Caddy or nginx. With nginx, the stream needs
  `proxy_buffering off;` on `/api/games/*/stream`, `/api/farms/*/stream` and `/api/post/stream` (the backend also sends
  `X-Accel-Buffering: no`).
- Behind the Next.js proxy, Caddy must pass on the visitor's address
  (`header_up X-Forwarded-For {header.X-Forwarded-For}`). By default it sends the address of
  Vercel, and every limit per IP counts for all visitors together.
- Two systemd services, `maze-model` (llama-server `--jinja`, `-np` =
  `LLM_MAX_CONCURRENCY`) and `maze-api`. `maze-api` may start first: it polls the
  model's `/health` every 10 s and refuses new games while the model is down. In a
  running game, a model that is down, failing or slower than `LLM_DECISION_DEADLINE_MS`
  is replaced by the teacher for that decision (`teacher_fallbacks` in the metrics log).
  The farm model is a third service on port 4011; while it is down the teacher decides.
  The spam model is a fourth one on port 4012 (repository `spam-gemma3-270m`); while it
  is down the word rules decide.
- On SIGTERM the server stops taking games, ends running ones with `interrupted`,
  flushes MongoDB, and exits within 10 s. Logs are JSON when not on a terminal.
