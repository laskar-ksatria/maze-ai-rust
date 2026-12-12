# Maze AI — Requirement Backend Rust

> Versi 1 · 1 Desember 2026
> Cakupan: **hanya backend Rust**. Frontend (Vercel) dan repo model (llama-server) dibahas sebatas kontrak yang harus dipenuhi backend.
> Model masih dalam proses training. Karena itu backend wajib punya **mode mock** (bagian 9) supaya frontend bisa diintegrasikan sekarang.

---

## 1. Tujuan

Backend Rust adalah **wasit dan stasiun siaran** permainan Maze:

1. Membuat map labirin acak.
2. Menjalankan permainan: menyusun prompt, memanggil model lewat API, menjalankan gerakan (`walk()`), menghitung label dan petunjuk.
3. Menyiarkan setiap langkah ke browser secara live (SSE), supaya pemain bisa melihat robot bergerak.
4. Menyimpan riwayat game ke MongoDB.

Model **tidak pernah** melihat map asli. Map asli hanya dipegang backend (dan boleh dikirim ke frontend untuk panel "Real world").

---

## 2. Arsitektur dan deployment

```
Browser (Vercel: maze-ai-web)
   │ HTTPS  REST + SSE
   ▼
Caddy / Nginx  (VPS, :443)              ← satu-satunya port publik
   │
   ▼
Rust backend   127.0.0.1:8080            ← dokumen ini
   │ HTTP  POST /v1/chat/completions
   ▼
llama-server   127.0.0.1:4010            ← repo model (Qwen GGUF, --jinja)

MongoDB        (MONGODB_URI)
```

| Aturan | Keterangan |
|---|---|
| Satu VPS | Backend dan model di mesin yang sama. Model diakses lewat `localhost:4010`. |
| Bind lokal | Backend bind ke `127.0.0.1`, bukan `0.0.0.0`. Internet hanya lewat reverse proxy. |
| RAM | VPS 2 GB untuk model. Backend harus hemat: target **< 100 MB** RSS pada 20 game aktif. |
| SSE di proxy | Nginx wajib `proxy_buffering off;` untuk `/api/games/*/stream`. Caddy tidak perlu pengaturan khusus. |
| Proses | Dua service systemd: `maze-model` dan `maze-api`. `maze-api` boleh start lebih dulu; ia menunggu `/health` model (bagian 8.4). |

---

## 3. Konfigurasi (environment)

| Variabel | Wajib | Default | Arti |
|---|---|---|---|
| `MONGODB_URI` | ya | – | Connection string MongoDB |
| `MONGODB_DB_NAME` | ya | – | Nama database |
| `BIND_ADDR` | | `127.0.0.1:8080` | Alamat HTTP backend |
| `CORS_ORIGINS` | | `https://maze-ai-web-dun.vercel.app` | Daftar origin, dipisah koma |
| `LLM_MODE` | | `http` | `http` = panggil llama-server, `mock` = guru bawaan (bagian 9) |
| `LLM_BASE_URL` | | `http://127.0.0.1:4010/v1` | Base URL API OpenAI-compatible |
| `LLM_MODEL` | | `maze-qwen3.5-0.8b` | Nilai field `model` di request |
| `LLM_TIMEOUT_MS` | | `30000` | Batas waktu satu panggilan model |
| `LLM_DECISION_DEADLINE_MS` | | `5000` | Batas tunggu satu keputusan (termasuk antre slot) sebelum guru bawaan yang memutuskan |
| `LLM_MAX_TOKENS` | | `128` | `max_tokens` per panggilan |
| `LLM_MAX_CONCURRENCY` | | `2` | Panggilan model paralel. **Samakan dengan `-np` llama-server** |
| `MOCK_DELAY_MS` | | `400` | Jeda buatan per panggilan di mode mock |
| `MAZE_LEVEL` | | `forest` | Level map yang dibuat. Produksi: hanya `forest` |
| `MAZE_GUARD` | | `refuse` | `off`, `refuse`, atau `override` (bagian 7.5) |
| `MAZE_PROMPT_DIR` | | `./prompts` | Folder `system.txt` dan `tools.json` |
| `MAX_ACTIVE_GAMES` | | `20` | Game berjalan + menunggu, seluruh server |
| `MAX_ACTIVE_PER_SESSION` | | `1` | Game aktif per session |
| `CREATE_RATE_PER_MIN` | | `10` | Batas `POST /api/games` per IP per menit |
| `STORE_EVENTS` | | `true` | Simpan event SSE ke Mongo (untuk replay dan debug) |
| `STORE_LLM_CALLS` | | `true` | Simpan request/response model ke Mongo (bahan training ulang) |
| `DATA_TTL_DAYS` | | `14` | Umur data event dan panggilan model sebelum dihapus otomatis |
| `RUST_LOG` | | `info` | Level log `tracing` |

Konfigurasi dibaca sekali saat start (crate `dotenvy` untuk `.env` di development). Nilai yang tidak valid → proses berhenti dengan pesan jelas.

---

## 4. Stack dan struktur proyek

### 4.1 Crate

| Kebutuhan | Crate |
|---|---|
| HTTP + SSE | `axum`, `tower-http` (cors, trace, limit) |
| Async runtime | `tokio`, `tokio-stream` (`BroadcastStream`) |
| Klien model | `reqwest` (fitur `json`, `rustls-tls`) |
| JSON | `serde`, `serde_json` |
| MongoDB | `mongodb` (driver resmi, async) + `bson` |
| Acak | `rand` (`StdRng`, bisa di-seed) |
| ID | `uuid` (v4) |
| Error | `thiserror` (library), `anyhow` (main) |
| Log | `tracing`, `tracing-subscriber` |
| Rate limit | `tower_governor` atau implementasi sederhana di memori |

Klien OpenAI generik **tidak** dipakai. Struct `serde` sendiri lebih mudah dikendalikan, dan formatnya harus persis (bagian 6).

### 4.2 Struktur folder

```
maze-api/
├─ Cargo.toml
├─ prompts/
│  ├─ system.txt          # system prompt, byte-identik dengan saat training
│  └─ tools.json          # 4 definisi tool, identik dengan saat training
├─ fixtures/golden/       # hasil export_golden.py (bagian 11)
├─ src/
│  ├─ main.rs             # config, Mongo, router, graceful shutdown
│  ├─ config.rs
│  ├─ state.rs            # AppState: registry game, semaphore, klien
│  ├─ maze/
│  │  ├─ generator.rs     # generate_maze_map
│  │  ├─ game.rs          # MazeGame: memory, visited, walk, stats
│  │  ├─ labels.rs        # label 4 arah, BFS, guide
│  │  └─ text.rs          # SEMUA string yang dilihat model (bagian 6)
│  ├─ engine/
│  │  ├─ runner.rs        # game loop per game (tokio task)
│  │  ├─ guard.rs         # penjaga gerakan sia-sia
│  │  └─ events.rs        # tipe event + broadcast + buffer replay
│  ├─ llm/
│  │  ├─ client.rs        # trait LlmClient + HttpLlm
│  │  ├─ mock.rs          # MockLlm (guru bawaan)
│  │  └─ types.rs         # struct request/response OpenAI-compatible
│  ├─ http/
│  │  ├─ games.rs         # REST
│  │  ├─ stream.rs        # SSE
│  │  └─ health.rs
│  └─ store/
│     ├─ mongo.rs
│     └─ models.rs
└─ tests/
   ├─ golden.rs           # kecocokan teks dengan Python (wajib)
   ├─ generator.rs        # sifat map
   └─ e2e_mock.rs         # satu game penuh dengan MockLlm
```

---

## 5. Logika maze

Semua aturan ini adalah port dari `maze_env.py` di notebook training, yang sudah diverifikasi sama persis dengan `maze-map-tools.md`. **Kalau ada keraguan, perilaku Python adalah acuannya**, dan dibuktikan lewat golden test (bagian 11).

### 5.1 Koordinat dan grid

- `grid[y][x]`: `0` = jalan, `1` = dinding. `x` ke kanan, `y` ke bawah.
- Urutan arah **selalu** `up (0,-1)`, `down (0,1)`, `left (-1,0)`, `right (1,0)`. Urutan ini menentukan urutan label dan hasil BFS saat ada jarak yang sama.

### 5.2 Generator

| Level | Ukuran | Rentang rute terpendek start→exit |
|---|---|---|
| `forest` | 21 × 15 | 45–90 |
| `cave` | 31 × 21 | 130–260 (tidak dipakai di produksi, tetap didukung) |

Algoritma:
1. Grid penuh dinding. Start = salah satu dari 4 pojok dalam: `(1,1)`, `(W-2,1)`, `(1,H-2)`, `(W-2,H-2)`, dipilih acak.
2. **Recursive backtracker** dengan stack: dari sel sekarang, pilih acak tetangga berjarak 2 yang masih dinding dan berada di dalam batas, buka sel tengah dan sel tujuan, push. Tidak ada tetangga → pop.
3. BFS dari start. Kandidat exit = semua **jalan buntu** (tepat 1 tetangga jalan), selain start, dengan jarak dalam rentang level.
4. Tidak ada kandidat → ulangi dari langkah 1. Ada → pilih satu acak.
5. Simpan `shortest_path` (jarak BFS ke exit) dan `dead_ends` (jumlah jalan buntu selain start).

Sifat yang wajib terpenuhi (diuji di `tests/generator.rs` dengan ≥ 1000 map): lebar/tinggi ganjil, semua tepi dinding, perfect maze (jumlah sel jalan − 1 = jumlah pasangan tetangga jalan, dan semua jalan terhubung), exit adalah jalan buntu, rute terpendek dalam rentang.

Generator tidak perlu menghasilkan map yang sama dengan Python untuk seed yang sama. Yang wajib sama adalah semua yang terjadi **setelah** map ada.

### 5.3 State satu game (`MazeGame`)

| Field | Arti |
|---|---|
| `pos` | Posisi gladiator |
| `memory[y][x]` | `-1` belum diketahui, `0` jalan, `1` dinding (catatan gladiator) |
| `visited` | Himpunan sel yang pernah diinjak |
| `exit_known` | `true` sejak exit pernah teraba (berada tepat di sebelah) |
| `steps`, `wall_hits`, `cells_moved` | Statistik |
| `done` | `true` setelah keluar |

**Meraba (`sense`)**: setiap kali berdiri di sebuah sel (termasuk start), keempat tetangganya dicatat ke `memory` dari grid asli. Kalau salah satunya exit → `exit_known = true`. Sel yang diinjak ditandai `visited` dan `memory = 0`.

### 5.4 Label 4 arah

Untuk tetangga `n` dari posisi `p`, cek berurutan:

| Urutan | Kondisi | Label |
|---|---|---|
| 1 | `n == exit` dan `exit_known` | `EXIT` |
| 2 | `memory[n] == 1` | `wall` |
| 3 | `n` belum `visited` | `open (new)` |
| 4 | BFS dari `n` lewat sel `memory == 0`, **tanpa memasuki `p`**, menemukan sel yang belum `visited` atau exit | `open (visited)` |
| 5 | selain itu | `explored (nothing left)` |

### 5.5 Petunjuk (`guide`)

Keduanya memakai BFS dari `pos` lewat sel `memory == 0`, dengan tetangga diperiksa dalam urutan arah baku. Hasilnya adalah arah langkah pertama dari rute terpendek.

| Prioritas | Kondisi | Teks |
|---|---|---|
| 1 | `exit_known` dan rute ke exit ada | `The exit is at ({ex},{ey}). Next: call move_{d}.` |
| 2 | Tidak ada label `open (new)` di sekitar, dan ada sel jalan yang belum `visited` | `Nothing new here. Next: call move_{d} (toward the nearest unexplored way).` |
| 3 | Selain itu | tidak ada petunjuk |

### 5.6 `walk(direction)`

1. `done` → `stopped`, pesan `The game was stopped.`
2. Sel tujuan dinding (grid asli) → `steps += 1`, `wall_hits += 1`, posisi tetap, hasil `wall`.
3. Selain itu, ulangi:
   - Pindah ke sel tujuan: `n += 1`, `steps += 1`, `cells_moved += 1`.
   - Sel itu exit → `done = true`, hasil `exit`.
   - Raba sel itu.
   - Berhenti kalau `n >= 40` (`CORRIDOR_MAX_CELLS`).
   - Hitung tetangga jalan (grid asli) **selain sel asal langkah ini**. Lanjut hanya kalau jumlahnya tepat 1 **dan** itu bukan exit. Selain itu berhenti (persimpangan, jalan buntu, atau exit di sebelah).
4. Hasil `moved`.

Setiap sel yang dilewati memicu event `step` (bagian 8.3), dan tabrakan memicu event `bump`.

### 5.7 Statistik

| Field | Rumus |
|---|---|
| `steps` | sel yang dilalui + tabrakan |
| `wall_hits` | jumlah tabrakan |
| `game_ms` | `cells_moved × 300 + wall_hits × 380` |
| `mapped_pct` | `round(100 × jalan_yang_diketahui ÷ total_jalan)`, dengan **pembulatan setengah ke genap** (perilaku `round()` Python: 28,5 → 28). Jangan pakai `f64::round` |
| `shortest_path` | dari generator |

---

## 6. Teks yang dilihat model (harus byte-identik)

Model dilatih dengan teks persis dari simulator Python. **Satu spasi berbeda saja sudah membuat input berbeda dari data latih.** Semua string dikumpulkan di `src/maze/text.rs` dan dibuktikan dengan golden test.

### 6.1 Template

| Nama | Format |
|---|---|
| Label sekitar | `up {L}, down {L}, left {L}, right {L}` (dipisah `", "`) |
| `moved` | `Followed the corridor {n} cell(s) to ({x},{y}). Around you: {labels}.` |
| `wall` | `BUMP! That is a wall. You are still at ({x},{y}). Around you: {labels}.` |
| Petunjuk | Kalau ada, ditambahkan ke `moved`/`wall` dengan **satu spasi** di depannya |
| `exit` | `You ESCAPED at ({x},{y})!` |
| `stopped` | `The game was stopped.` |
| Prompt ronde 1 | `The maze is {W}x{H}. You start at ({x},{y}). Around you: {labels}. Find the exit. Go!` |
| Prompt ronde 2+ | Lihat 6.2 |

Koordinat ditulis tanpa spasi: `(3,9)`, bukan `(3, 9)`.

### 6.2 Prompt ronde berikutnya

Baris dipisah `\n`, tanpa baris kosong, tanpa `\n` di akhir:

```
You have not escaped yet. You are at ({x},{y}). Around you: {labels}.
Your map (@ you, # wall, . path, E exit, ? unknown):
{peta ASCII, H baris, masing-masing W karakter}
{petunjuk, hanya kalau ada}
Keep moving.
```

Karakter peta per sel, dengan prioritas dari atas: `@` posisi gladiator, `E` exit (kalau `exit_known`), `?` memory −1, `.` memory 0, `#` memory 1.

### 6.3 Hasil tool (isi pesan `tool`)

Format JSON harus sama dengan `json.dumps(..., ensure_ascii=False)` milik Python, yaitu **dengan spasi setelah `:` dan `,`**, urutan key `result` lalu `message`:

```
{"result": "moved", "message": "Followed the corridor 6 cell(s) to (3,9). Around you: ..."}
```

`serde_json::to_string` menghasilkan format tanpa spasi, jadi **jangan dipakai langsung**. Bentuk string secara manual, misalnya:

```rust
format!(r#"{{"result": {}, "message": {}}}"#,
        serde_json::to_string(result)?, serde_json::to_string(message)?)
```

### 6.4 System prompt dan tools

- `prompts/system.txt` dan `prompts/tools.json` harus **identik** dengan `SYSTEM_PROMPT` dan `TOOLS` di `maze_data.py` yang dipakai saat training. `export_golden.py` mengekspor keduanya ke `fixtures/golden/_prompt.json`, dan test memastikan file di `prompts/` sama.
- 4 tools: `move_up`, `move_down`, `move_left`, `move_right`, tanpa parameter (`{"type":"object","properties":{},"required":[]}`).
- Kalau system prompt diubah, model harus dilatih ulang.

### 6.5 Riwayat percakapan

Setiap panggilan model mengirim:

```
system    → isi system.txt
user      → prompt ronde (6.1 atau 6.2)
assistant → { content: kalimat rencana, tool_calls: [satu panggilan] }
tool      → { tool_call_id, name, content: JSON 6.3 }
... (berulang sampai 16 giliran)
```

- `content` assistant = teks yang dikembalikan model, setelah blok `<think>…</think>` dibuang dan spasi di ujung dipotong. Boleh string kosong.
- `tool_calls[0]`: `{"id": "call_{n}", "type": "function", "function": {"name": "move_x", "arguments": "{}"}}`.
- Pesan `tool`: `{"role": "tool", "tool_call_id": "call_{n}", "name": "move_x", "content": "..."}`.

---

## 7. Game loop (`engine/runner.rs`)

Satu game = satu `tokio::task`. Task ini **tidak terikat** ke koneksi browser: event dikirim ke channel, dan browser boleh datang dan pergi.

### 7.1 Konstanta

| Nama | Nilai |
|---|---|
| `STEPS_PER_ROUND` | 16 panggilan model per ronde |
| `MAX_IDLE_ROUNDS` | 3 ronde berturut-turut tanpa satu langkah pun → `limit` |
| `MAX_MODEL_CALLS` | 200 per game → `limit` |
| `CORRIDOR_MAX_CELLS` | 40 |
| `MOVE_MS` / `BUMP_MS` | 300 / 380 |
| `READY_TIMEOUT` | 2 menit dari `ready` tanpa `start` → `expired` |
| `DISCONNECT_GRACE` | 60 detik tanpa penonton SSE saat `running` → `stopped` |

### 7.2 Status game

```
ready ──start──► queued ──slot model──► running ──► ended (exit | stopped | limit | error)
  │                                        ▲
  └── 2 menit tanpa start ──► expired      │ (antre lagi setiap panggilan model)
```

### 7.3 Satu ronde

```
messages = [system, user(prompt ronde)]
untuk i dalam 1..=16:
    cek stop / batas panggilan
    kirim event `thinking`
    ambil izin semaphore model (kirim `waiting` kalau harus antre)
    panggil model → (content, arah?)
    lepas izin
    arah kosong → akhiri ronde (break)
    guard (7.5) → mungkin ditolak / diganti
    kirim event `thought` (kalau content tidak kosong)
    walk(arah) → event `step` per sel / `bump`
    kirim event `move`
    tambahkan pesan assistant + tool ke messages
    hasil exit → akhiri game `exit`
ronde tanpa satu pun hasil moved/exit → idle += 1, selain itu idle = 0
idle == 3 → akhiri game `limit`
```

### 7.4 Membaca jawaban model

1. Ambil `choices[0].message.tool_calls[0].function.name`. Nama valid hanya 4 tool di atas.
2. Kalau `tool_calls` kosong, cari pola `move_(up|down|left|right)` di `content`. Kalau ketemu, pakai dan catat `format_fallback = true` di log dan Mongo (model menulis tool call sebagai teks).
3. Kalau lebih dari satu tool call, **hanya yang pertama dijalankan**. Data latih selalu satu panggilan per giliran.
4. Tidak ada arah sama sekali → ronde berakhir (sama seperti backend lama).

### 7.5 Guard (penjaga gerakan sia-sia)

| Mode | Perilaku |
|---|---|
| `off` | Semua arah dijalankan apa adanya. |
| `refuse` (default) | Gerakan pasti sia-sia **ditolak tanpa berjalan**. Pesan tool: `{"result": "refused", "message": "Not {dir}: {alasan}. Choose one of: {daftar}."}`. Dua penolakan atau tabrakan berturut-turut → ronde baru dengan percakapan bersih. |
| `override` | Gerakan sia-sia diganti dengan pilihan guru (bagian 9), event `move` diberi `overridden: true`. Game pasti selesai, tapi pemain perlu tahu ada koreksi. |

Gerakan yang dianggap sia-sia:

| Kasus | Alasan (`{alasan}`) |
|---|---|
| Arah ke dinding yang sudah pernah ditabrak dari sel ini | `that is a wall you already hit` |
| Label `explored (nothing left)` | `that way is explored, nothing left there` (sama dengan contoh di dokumen) |
| Label `open (visited)` padahal ada `open (new)` | `there is a new way here` |

`{daftar}` = arah berlabel `EXIT`, kalau tidak ada maka `open (new)`, kalau tidak ada maka arah petunjuk, ditulis `move_x` dipisah `", "`.

> Catatan: model **tidak dilatih** dengan hasil `refused`. Kalau model terlatih sudah ±100% di evaluasi, guard hampir tidak pernah terpicu. Pantau berapa kali guard terpicu (bagian 10) sebelum memutuskan mode final.

### 7.6 Akhir game

| `reason` | Kapan |
|---|---|
| `exit` | Gladiator keluar |
| `stopped` | `POST /stop`, atau 60 detik tanpa penonton |
| `limit` | 3 ronde menganggur, atau 200 panggilan model |
| `error` | Panggilan model gagal 2× berturut-turut (timeout, HTTP 5xx, JSON rusak) |
| `expired` | Tidak di-`start` dalam 2 menit |

Saat berakhir: kirim event `end`, simpan dokumen game ke Mongo, tutup channel setelah buffer replay terkirim, hapus dari registry memori setelah 5 menit.

---

## 8. API untuk frontend

Prefix `/api`. JSON UTF-8. Error selalu berbentuk:

```json
{ "error": { "code": "game_not_found", "message": "Game tidak ditemukan" } }
```

### 8.1 Session

- Frontend membuat UUID v4 sekali, menyimpannya di `localStorage`, dan mengirimnya di header **`X-Session-Id`** pada request REST.
- Session dipakai untuk: batas game aktif per session, hak menghentikan game, dan daftar riwayat.
- **SSE tidak memakai header** (`EventSource` tidak bisa mengirim header custom). Stream cukup diakses dengan `game_id` (UUID v4 yang tidak bisa ditebak). Siapa pun yang punya `game_id` boleh menonton.

### 8.2 Endpoint

| Method | Path | Fungsi | Respons |
|---|---|---|---|
| `GET` | `/health` | Status backend, model, Mongo | `200 {"status":"ok","llm":"up","mongo":"up","mode":"http"}` atau `503` |
| `POST` | `/api/games` | Buat map baru (status `ready`) | `201` + snapshot game |
| `POST` | `/api/games/{id}/start` | Mulai game loop | `202 {"status":"queued"}` |
| `POST` | `/api/games/{id}/stop` | Hentikan (hanya pemilik session) | `202 {"status":"stopping"}` |
| `GET` | `/api/games/{id}` | Snapshot terbaru (memori atau Mongo) | `200` + snapshot |
| `GET` | `/api/games/{id}/stream` | Event live (SSE) | `text/event-stream` |
| `GET` | `/api/games?limit=20` | Riwayat game milik session | `200 {"games":[…]}` |

`POST /api/games`, body opsional: `{"level": "forest"}`. Level selain `MAZE_LEVEL` ditolak `400 invalid_level`.

Snapshot game:

```json
{
  "game_id": "3f2a…",
  "status": "ready",
  "level": "forest",
  "width": 21, "height": 15,
  "start": {"x": 1, "y": 13},
  "exit": {"x": 19, "y": 13},
  "shortest_path": 54,
  "grid": [[1,1,…],[…]],
  "memory": [[-1,1,…],[…]],
  "pos": {"x": 1, "y": 13},
  "stats": {"steps": 0, "wall_hits": 0, "mapped_pct": 3, "game_ms": 0, "model_calls": 0, "rounds": 0},
  "reason": null,
  "created_at": "2026-12-01T13:00:00Z"
}
```

Kode error minimal: `invalid_level`, `game_not_found`, `not_owner`, `invalid_state` (misalnya start dua kali), `too_many_active_games` (`429`), `rate_limited` (`429`), `llm_unavailable` (`503`, saat create kalau mode `http` dan model mati).

### 8.3 Event SSE

Format SSE standar. Setiap event punya `id` berupa nomor urut per game (mulai 1) dan `data` JSON satu baris.

```
id: 42
event: step
data: {"x":3,"y":11,"t_ms":1800,"revealed":[[2,11,1],[4,11,0]]}
```

| Event | Data | Untuk frontend |
|---|---|---|
| `snapshot` | snapshot lengkap (8.2) | Dikirim pertama setiap kali tersambung |
| `queued` | `{"position": 1}` | "Menunggu giliran…" |
| `start` | `{"round": 1}` | Game mulai |
| `round` | `{"round": 2, "reason": "steps"}` `reason`: `steps`, `no_tool_call`, `guard` | Log |
| `thinking` | `{"call": 7}` | Indikator robot berpikir |
| `thought` | `{"call": 7, "text": "Trying the new path down."}` | Gelembung pikiran / log |
| `step` | `{"x":3,"y":11,"t_ms":1800,"revealed":[[x,y,v],…]}` | Gerakkan robot satu sel, buka kabut |
| `bump` | `{"x":7,"y":9,"dir":"up","t_ms":2180}` | Animasi tabrakan |
| `move` | `{"call":7,"dir":"down","result":"moved","cells":6,"pos":{"x":5,"y":5},"guided":true,"overridden":false}` | Ringkasan satu keputusan untuk log |
| `refused` | `{"call":8,"dir":"left","reason":"that way is explored, nothing left there"}` | Log |
| `end` | `{"reason":"exit","stats":{…},"duration_ms":41000}` | Layar hasil |
| `error` | `{"code":"llm_timeout","message":"…"}` | Peringatan (game mungkin lanjut) |

Keterangan field:
- `revealed`: sel yang **baru** diketahui di langkah itu, `[x, y, nilai]` dengan nilai `0` jalan atau `1` dinding. Frontend tidak perlu menghitung kabut sendiri.
- `t_ms`: waktu animasi kumulatif (300 ms per sel, 380 ms per tabrakan). Backend mengirim event secepat mungkin; **frontend yang mengantre dan memutar animasi dengan kecepatan tetap**, supaya gerakan tetap mulus walau model kadang lambat.
- `guided`: `true` kalau arah yang dipilih sama dengan petunjuk `Next:`.
- Komentar keep-alive `: ping` setiap 15 detik.

Penyambungan ulang:
- Setiap game menyimpan buffer semua event-nya di memori (maks ±5.000 event).
- Kalau browser mengirim header `Last-Event-ID`, backend mengirim `snapshot` lalu event setelah id itu.
- Setelah `end`, stream ditutup. Game yang sudah dihapus dari memori diputar ulang dari Mongo kalau `STORE_EVENTS=true`, kalau tidak hanya `snapshot` + `end`.

---

## 9. Kontrak dengan repo model

### 9.1 Mode `http`

```
POST {LLM_BASE_URL}/chat/completions
Content-Type: application/json
```

```json
{
  "model": "maze-qwen3.5-0.8b",
  "messages": [ … bagian 6.5 … ],
  "tools": [ … isi prompts/tools.json … ],
  "tool_choice": "auto",
  "temperature": 0,
  "max_tokens": 128,
  "stream": false
}
```

Respons yang dibaca:

```json
{ "choices": [ { "message": {
    "content": "Trying the new path down.",
    "tool_calls": [ { "id": "…", "type": "function",
                      "function": { "name": "move_down", "arguments": "{}" } } ] },
  "finish_reason": "tool_calls" } ] }
```

- Model dijalankan dengan `llama-server --jinja`, supaya chat template sama dengan saat training.
- Batas tunggu `LLM_DECISION_DEADLINE_MS`, termasuk antre slot. Lewat batas, model mati, atau model gagal → guru (`expert_action`) memutuskan giliran itu dan game lanjut; giliran berikutnya ke model lagi. Event SSE sama persis; sumber keputusan hanya ada di log dan `maze_llm_calls.source` (`model`, `mock`, `teacher_timeout`, `teacher_error`). Untuk training ulang, pakai hanya `source = model`.
- Semaphore global dengan `LLM_MAX_CONCURRENCY` izin. Game yang menunggu izin mendapat event `queued` / posisi antrean.
- `GET {host}:4010/health` dicek saat start dan setiap 10 detik. Hasilnya muncul di `/health` backend. Selama model mati, `POST /api/games` menolak dengan `503 llm_unavailable`.

### 9.2 Mode `mock`

Untuk mengembangkan frontend sekarang, sebelum model selesai dilatih.

- `MockLlm` mengimplementasikan trait yang sama dengan `HttpLlm`, tapi menjawab dengan **guru** (port `expert_action` + `thought_for` dari `maze_data.py`): exit di sebelah → masuk; ada petunjuk → ikuti; satu `open (new)` → ambil; beberapa → pilih yang paling menjauhi pojok start (seri: urutan up, down, left, right).
- Jeda `MOCK_DELAY_MS` per panggilan supaya terasa seperti model sungguhan.
- Opsional: `MOCK_ERROR_RATE` (misalnya `0.05`) untuk menguji penanganan tabrakan dan guard.
- Mock bekerja langsung dari state game (bukan dari teks), jadi tetap 100% keluar.

```rust
#[async_trait]
pub trait LlmClient: Send + Sync {
    async fn decide(&self, req: &ChatRequest, game: &MazeGame) -> Result<Decision, LlmError>;
}
pub struct Decision { pub content: String, pub direction: Option<Dir>, pub format_fallback: bool }
```

---

## 10. MongoDB

Koneksi dari `MONGODB_URI`, database `MONGODB_DB_NAME`. Indeks dibuat otomatis saat start (idempoten). State game yang sedang berjalan **ada di memori**; Mongo untuk riwayat, replay, dan analisis. Kalau Mongo sedang mati, game tetap jalan dan penulisan dicoba ulang di belakang layar (jangan memblokir game loop).

### 10.1 `maze_sessions`

```json
{ "_id": "uuid-session", "created_at": ISODate, "last_seen_at": ISODate,
  "games_total": 12, "games_exited": 11, "ip_hash": "sha256…", "user_agent": "…" }
```
Indeks: `last_seen_at` (TTL 90 hari).

### 10.2 `maze_games`

```json
{ "_id": "uuid-game", "session_id": "uuid-session", "level": "forest",
  "status": "ended", "reason": "exit",
  "created_at": ISODate, "started_at": ISODate, "ended_at": ISODate,
  "map": { "width": 21, "height": 15, "start": {…}, "exit": {…},
           "shortest_path": 54, "dead_ends": 11, "grid": [[…]] },
  "stats": { "steps": 98, "wall_hits": 0, "mapped_pct": 61, "game_ms": 29400,
             "model_calls": 14, "rounds": 1 },
  "llm": { "mode": "http", "model": "maze-qwen3.5-0.8b",
           "avg_latency_ms": 820, "format_fallbacks": 0, "guard_refusals": 0, "overrides": 0 } }
```
Indeks: `{session_id: 1, created_at: -1}`, `{status: 1}`, `{created_at: -1}`.

### 10.3 `maze_game_events` (kalau `STORE_EVENTS=true`)

```json
{ "game_id": "uuid-game", "seq": 42, "type": "step", "data": {…}, "ts": ISODate }
```
Indeks: unik `{game_id: 1, seq: 1}`, TTL `ts` sesuai `DATA_TTL_DAYS`. Ditulis per batch (misalnya setiap 50 event atau 2 detik).

### 10.4 `maze_llm_calls` (kalau `STORE_LLM_CALLS=true`)

```json
{ "game_id": "uuid-game", "call": 7, "round": 1,
  "request_messages": [ … ], "response_content": "…", "tool_name": "move_down",
  "format_fallback": false, "guard": "none", "latency_ms": 640, "ts": ISODate }
```
Indeks: `{game_id: 1, call: 1}`, TTL `ts`.

Koleksi ini adalah **bahan training ulang**: percakapan nyata dari produksi bisa diekspor, dinilai dengan guru, dan dipakai untuk melatih versi model berikutnya.

### 10.5 Saat backend restart

Game yang tercatat `running`/`queued`/`ready` di Mongo saat start diubah menjadi `ended` dengan `reason: "interrupted"`.

---

## 11. Pengujian (kriteria diterima)

### 11.1 Golden test (wajib, memblokir rilis)

`export_golden.py` (lampiran A) dijalankan sekali dari folder notebook, lalu hasilnya disalin ke `fixtures/golden/`:

| File | Isi |
|---|---|
| `_prompt.json` | `system` dan `tools` persis seperti saat training |
| `doc_map.json` | Map dan 8 langkah dari `maze-map-tools.md`, plus prompt ronde berikutnya |
| `forest_000.json` … | Game guru lengkap per ronde: prompt user, pesan assistant, pesan tool, hasil, statistik akhir. ±10% langkahnya sengaja salah (tabrakan / jalan habis) |

`tests/golden.rs`, dengan **guard `off`**, untuk setiap file:
1. Bangun `MazeGame` dari `map`.
2. Per ronde: string prompt user buatan Rust == `user`.
3. Per giliran: jalankan arah dari `assistant.tool_calls[0]`, lalu `tool.content` buatan Rust == file, **dibandingkan byte per byte**.
4. Akhir game: `stats` dan `escaped` sama.

### 11.2 Test lain

| Test | Isi |
|---|---|
| `tests/generator.rs` | ≥ 1000 map per level memenuhi sifat 5.2 |
| `tests/e2e_mock.rs` | Game penuh lewat HTTP + SSE dengan `MockLlm` (`MOCK_DELAY_MS=0`): urutan event valid, `end.reason == "exit"`, Mongo terisi |
| Guard | Kasus tabel 7.5 menghasilkan `refused` / `override` yang benar |
| Reconnect | Putus di tengah, sambung lagi dengan `Last-Event-ID`, tidak ada event hilang atau dobel |
| Beban | 20 game mock serentak: RSS < 100 MB, tidak ada event tertunda > 1 detik |

### 11.3 Definition of done

- Semua test di atas lulus di CI (`cargo test`), plus `cargo clippy -- -D warnings` dan `cargo fmt --check`.
- Frontend demo bisa: Generate maze → Start → robot bergerak live di kedua panel → layar hasil, dengan `LLM_MODE=mock`.
- Mengganti ke `LLM_MODE=http` tidak butuh perubahan kode, cukup env.

---

## 12. Non-fungsional

| Aspek | Requirement |
|---|---|
| Keamanan | CORS hanya `CORS_ORIGINS`. Body request maks 4 KB. `X-Session-Id` harus UUID valid. IP disimpan sebagai hash, tidak mentah. |
| Rate limit | `CREATE_RATE_PER_MIN` per IP untuk `POST /api/games`. `MAX_ACTIVE_GAMES` dan `MAX_ACTIVE_PER_SESSION` dicek saat create dan start. |
| Log | `tracing` JSON di produksi. Setiap baris game memuat `game_id`. Jangan menulis `MONGODB_URI` ke log. |
| Shutdown | SIGTERM: berhenti menerima game baru, kirim `end` `reason: "interrupted"` ke game aktif, flush Mongo, keluar dalam 10 detik. |
| Observabilitas | `/health`, plus angka di log setiap menit: game aktif, antrean model, rata-rata latensi model, jumlah guard dan fallback. |

---

## 13. Di luar cakapan versi ini

- Login, akun, kuota harian, dan hadiah (XP, sesi Training).
- Level Cave di produksi (tetap didukung kode, tidak diekspos).
- Leaderboard dan replay publik.
- Streaming token model (`stream: true`). Satu keputusan cukup pendek, jadi respons utuh lebih sederhana.

---

## Lampiran A — `export_golden.py`

Simpan di folder yang sama dengan `maze_env.py` dan `maze_data.py` (hasil cell 6 dan 7 notebook), lalu jalankan:

```bash
python export_golden.py --out fixtures/golden --forest 30 --cave 10
```

Hasil uji saya: 41 file game (±670 KB), semua game guru keluar, dan mencakup hasil `moved`, `wall`, dan `exit`.

```python
"""Ekspor game "kunci jawaban" dari simulator Python untuk menguji port Rust."""
import argparse, json, os, random

from maze_env import DOC_MAP, MazeGame, STEPS_PER_ROUND, MAX_MODEL_CALLS, generate_maze_map
from maze_data import (SYSTEM_PROMPT, TOOLS, assistant_msg, expert_action, noisy_action,
                       thought_for, tool_msg)


def record_game(maze, seed, noise=0.1):
    rnd = random.Random(seed)
    random.seed(seed)  # thought_for() memakai random global
    g = MazeGame(maze)
    rounds, calls, r = [], 0, 0
    while not g.done and calls < MAX_MODEL_CALLS:
        cur = {"user": g.first_prompt() if r == 0 else g.round_prompt(), "turns": []}
        for _ in range(STEPS_PER_ROUND):
            calls += 1
            d, kind = expert_action(g)
            thought = thought_for(g, d, kind)
            if kind != "exit" and rnd.random() < noise:
                bd = noisy_action(g)
                if bd:
                    d, thought = bd, ""
            a = assistant_msg(d, thought)
            res = g.walk(d)
            cur["turns"].append({"assistant": a, "tool": tool_msg(d, res), "result": res["result"]})
            if g.done:
                break
        rounds.append(cur)
        r += 1
    return {"map": maze, "rounds": rounds, "stats": g.stats(), "escaped": g.done, "model_calls": calls}


def doc_case():
    g = MazeGame(DOC_MAP)
    cur = {"user": g.first_prompt(), "turns": []}
    for d in ["up", "up", "left", "right", "right", "down", "down", "up"]:
        res = g.walk(d)
        cur["turns"].append({"assistant": assistant_msg(d, ""), "tool": tool_msg(d, res), "result": res["result"]})
    return {"map": DOC_MAP, "rounds": [cur], "next_round_user": g.round_prompt(),
            "stats": g.stats(), "escaped": g.done, "model_calls": 8}


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default="fixtures/golden")
    ap.add_argument("--forest", type=int, default=30)
    ap.add_argument("--cave", type=int, default=10)
    a = ap.parse_args()
    os.makedirs(a.out, exist_ok=True)
    json.dump({"system": SYSTEM_PROMPT, "tools": TOOLS},
              open(f"{a.out}/_prompt.json", "w"), ensure_ascii=False, indent=1)
    json.dump(doc_case(), open(f"{a.out}/doc_map.json", "w"), ensure_ascii=False, indent=1)
    n = 0
    for level, count in (("forest", a.forest), ("cave", a.cave)):
        for i in range(count):
            seed = 7_000_000 + (0 if level == "forest" else 50_000) + i
            case = record_game(generate_maze_map(level, random.Random(seed)), seed)
            json.dump(case, open(f"{a.out}/{level}_{i:03d}.json", "w"), ensure_ascii=False, indent=1)
            n += 1
    print(f"{n + 1} game + _prompt.json ditulis ke {a.out}")
```

Satu giliran di file golden berbentuk:

```json
{
 "assistant": {"role": "assistant", "content": "",
               "tool_calls": [{"type": "function", "function": {"name": "move_up", "arguments": {}}}]},
 "tool": {"role": "tool", "name": "move_up",
          "content": "{\"result\": \"moved\", \"message\": \"Followed the corridor 6 cell(s) to (3,9). Around you: up open (new), down open (new), left open (visited), right wall.\"}"},
 "result": "moved"
}
```

> Penting: `SYSTEM_PROMPT` yang diekspor harus versi yang **benar-benar dipakai** di training yang sedang berjalan. Kalau notebook sudah diubah sejak itu, ambil dari file `maze_data.py` di runtime Colab tempat training dijalankan.