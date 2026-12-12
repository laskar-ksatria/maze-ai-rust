# Maze AI — Requirement Backend Rust v2: Modul Kebun

> Versi 2 · 11 Desember 2026
> Dokumen ini **menambah** modul Kebun ke backend Rust `maze-api` (requirement v1, 1 Desember 2026). Semua isi v1 untuk Maze tetap berlaku dan tidak berubah.
> Model kebun: [`laskar-ks/farm-lfm2.5-350m`](https://huggingface.co/laskar-ks/farm-lfm2.5-350m) (fine-tune LFM2.5-350M).
> Acuan perilaku: `farm_env.py` dan `farm_data.py` di repo HF tersebut. **Kalau dokumen ini dan kode Python berbeda, kode Python yang benar**, dan perbedaannya akan tertangkap golden test (bagian 11).

---

## 1. Ringkasan

| | Maze (v1) | Kebun (v2, dokumen ini) |
|---|---|---|
| Dunia | Satu game per pemain, map acak, selesai saat keluar | Kebun yang **terus hidup**: tanaman tumbuh, ternak lapar, siang-malam |
| Peta | Gelap, diraba | Tetap 24×15, selalu sama |
| Satu panggilan model | Satu arah sampai persimpangan | **Satu tugas lengkap**: aksi + target + rute |
| Riwayat percakapan | Ronde 16 giliran | Tidak ada. Setiap keputusan berdiri sendiri |
| Model | Qwen3.5-0.8B di `127.0.0.1:4010` | LFM2.5-350M di `127.0.0.1:4011` |
| Kalau model gagal | Game berakhir `error` | Robot tidak pernah berhenti: keputusan **guru** dipakai sebagai cadangan |

Backend Rust menjadi **pemegang dunia kebun** (server-authoritative): simulasi berjalan di Rust, model hanya dimintai keputusan, dan frontend hanya menggambar apa yang dikirim lewat SSE.

---

## 2. Arsitektur

```
Browser (frontend Maze + Kebun)
   │ HTTPS  REST + SSE
   ▼
Caddy / Nginx (:443)
   ▼
maze-api (Rust)  127.0.0.1:8080
   ├─ modul maze  ── POST /v1/chat/completions ──► llama-server 127.0.0.1:4010  (Qwen, Maze)
   └─ modul farm  ── POST /v1/chat/completions ──► llama-server 127.0.0.1:4011  (LFM, Kebun)

MongoDB (MONGODB_URI)
```

- Satu binary Rust, dua modul. Klien LLM dipakai bersama (trait `LlmClient` dari v1), dengan dua instance berbeda alamat dan model.
- Kedua `llama-server` berjalan di VPS yang sama dan berbagi CPU (bagian 9).
- **Hewan yang berjalan-jalan di kandang dan kolam hanya hiasan di frontend.** Backend tidak mensimulasikannya, karena tidak memengaruhi robot.

### 2.1 Mode kebun

| Mode | Perilaku | Kapan dipakai |
|---|---|---|
| `shared` (default) | **Satu kebun bersama** (`id = "main"`) yang ditonton semua pengunjung, seperti siaran langsung | Hemat CPU: satu simulasi dan satu aliran panggilan model, berapa pun jumlah penonton |
| `per_session` | Setiap session membuat kebunnya sendiri (seperti game Maze) | Kalau setiap pengunjung harus punya kebun sendiri. Dibatasi `FARM_MAX_INSTANCES` |

Kode keduanya sama: registry instance kebun di memori. Mode `shared` hanya membuat satu instance saat start.

**Jeda saat tidak ada penonton** (`FARM_PAUSE_WHEN_IDLE=true`): kalau tidak ada koneksi SSE ke sebuah kebun selama 30 detik, waktu kebun berhenti (tidak ada tick, tidak ada panggilan model). Waktu jalan lagi saat ada penonton tersambung. Tanpa ini, kebun `shared` memanggil model sekitar sekali tiap 3 detik selama 24 jam.

---

## 3. Konfigurasi tambahan

| Variabel | Default | Arti |
|---|---|---|
| `FARM_ENABLED` | `true` | Matikan modul kebun tanpa mengganggu Maze |
| `FARM_MODE` | `shared` | `shared` atau `per_session` |
| `FARM_LLM_MODE` | `http` | `http` = model di 4011, `mock` = guru saja (tanpa model) |
| `FARM_LLM_BASE_URL` | `http://127.0.0.1:4011/v1` | |
| `FARM_LLM_MODEL` | `farm-lfm2.5-350m` | Harus sama dengan `--alias` llama-server kebun |
| `FARM_LLM_TIMEOUT_MS` | `8000` | Batas HTTP satu panggilan |
| `FARM_DECISION_DEADLINE_MS` | `5000` | Kalau model belum menjawab dalam waktu ini, pakai keputusan guru |
| `FARM_LLM_MAX_CONCURRENCY` | `2` | Samakan dengan `-np` llama-server kebun |
| `FARM_LLM_MAX_TOKENS` | `96` | Jawaban ±30–40 token |
| `FARM_SPEC_PATH` | `./prompts/farm/spec.json` | `farm_spec.json` dari repo HF (system prompt + 8 tools) |
| `FARM_PAUSE_WHEN_IDLE` | `true` | Lihat 2.1 |
| `FARM_MAX_INSTANCES` | `10` | Hanya untuk `per_session` |
| `FARM_SNAPSHOT_SEC` | `30` | Simpan keadaan kebun ke Mongo setiap N detik |
| `FARM_STORE_DECISIONS` | `true` | Simpan setiap keputusan ke Mongo (bahan training ulang) |
| `ADMIN_KEY` | kosong | Kunci untuk `POST /api/farms/main/reset` di mode `shared`. Kosong = reset dimatikan |

`MONGODB_URI`, `MONGODB_DB_NAME`, `CORS_ORIGINS`, `DATA_TTL_DAYS`, dan `RUST_LOG` tetap dari v1.

---

## 4. Struktur proyek tambahan

```
maze-api/
├─ prompts/farm/spec.json          # salinan farm_spec.json dari HF
├─ fixtures/golden_farm/           # hasil export_golden_farm.py (bagian 11)
│  ├─ spec.json
│  ├─ routes.json
│  └─ states.json
├─ src/farm/
│  ├─ map.rs        # peta tetap, walkable, REACHABLE, goal_cells
│  ├─ route.rs      # rute guru, teks rute, pemeriksa rute
│  ├─ world.rs      # FarmState: tanaman, pakan, robot, waktu, needs(), action_ok(), apply()
│  ├─ teacher.rs    # keputusan guru + kalimat cadangan
│  ├─ prompt.rs     # SEMUA string yang dilihat model kebun
│  └─ parse.rs      # membaca tool call dari respons model
├─ src/engine/farm_runner.rs        # loop tick + keputusan per instance kebun
├─ src/http/farm.rs                 # REST + SSE kebun
└─ tests/
   ├─ golden_farm.rs
   └─ e2e_farm_mock.rs
```

---

## 5. Logika kebun

Port dari `farm_env.py`. Semua waktu dalam **milidetik waktu-kebun**, disimpan sebagai `f64`.

### 5.1 Konstanta

| Nama | Nilai |
|---|---|
| `W × H` | 24 × 15 |
| `TANK`, `FEED`, `BAG` | 6, 3, 6 |
| `DAY` | 240.000 (satu hari = 4 menit) |
| `STEP_MS` | 170 per sel |
| `THINK_MS` | 200 (jeda setelah bekerja) |
| `WAIT_MS` | 500 (jeda saat `wait`) |
| `TICK_MS` | 40 (langkah simulasi) |
| Bobot skor | feed 1.5, fish 1.3, water 1.2, harvest 1.0, sow 0.6 |
| Durasi aksi | sleep 600, water 500, sow 500, harvest 500, feed 700, refill_water 800, deposit 800 |
| Tempat tetap | sumur (6,2), pintu gudang (2,3), pintu rumah (9,3) |
| Tempat pakan | ayam (14,5) jenis `feed`, sapi (20,5) jenis `feed`, ikan (17,11) jenis `fish` |

### 5.2 Peta (tetap)

```
    012345678901234567890123
 0  ........................
 1  .BBBBhh.HHHH.t...t...t..
 2  .BBBB.W.HHHH...t...t...t
 3  .BDBB..LHPHHL...........
 4  .======================.
 5  .=oooooooo=.##T##.##T##.
 6  s=oooooooo=.#...#.#...#t
 7  .==========.#...#.#...#.
 8  .=oooooooo=.#...#.#...#.
 9  .=oooooooo=.#####.#####.
10  .======================L
11  ...........L.~~~~~~~~~..
12  t.....t.....~~~~~~~~~~~.
13  ...t.....t...~~~~~~~~~.t
14  ..............t.....t...
```

`.` rumput, `=` jalan, `B` gudang, `D` pintu gudang, `W` sumur, `H` rumah, `P` pintu rumah, `L` lampu, `h` jerami, `s` orang-orangan sawah, `#` pagar, `T` tempat pakan, `~` kolam, `t` pohon, `o` tanah bedeng (baris 5–6 jagung, 8–9 gandum).

- **Bisa dilalui** = hanya rumput dan jalan.
- **`REACHABLE`** = sel yang bisa dicapai dari (3,4) dengan BFS: **191 sel**.
- **`goal_cells(target)`** = tetangga target (atas, bawah, kiri, kanan) yang ada di `REACHABLE`. Robot bekerja dari salah satu sel ini.
- Pembuatan peta persisnya ada di `build_map()` (`farm_env.py`). `routes.json` memastikan hasil port sama.

### 5.3 Keadaan satu kebun

| Bagian | Field |
|---|---|
| Waktu | `T` (ms sejak kebun dibuat) |
| 32 tanaman (urutan tetap: jagung baris 5 lalu 6, gandum baris 8 lalu 9, x = 2..9) | `x, y, bed, type (null = kosong), stage 0..3, wet, since, grow_at` |
| 3 tempat pakan (urutan: ayam, sapi, ikan) | `name, k, x, y, full, empty_at, since` |
| Robot | `x, y, tank, feed, bag, mode (think / walk / act / sleep), until, path, goal, inside` |
| Statistik | jumlah per aksi, per hari |

Keadaan awal kebun baru: robot di (3,4) dengan `mode = think`, `until = 800`, tangki 6, pakan 3, keranjang 0. Tanaman diacak seperti `Farm.__init__` (8% kosong, tahap 0–3, 55% basah). Ayam kenyang sampai 5.000 ms, sapi sampai 13.000 ms, ikan lapar sejak −3.000 ms. RNG Rust boleh berbeda dengan Python.

### 5.4 Waktu

```
tod   = (T + 40_000) mod 240_000
day   = floor((T + 40_000) / 240_000) + 1
phase = "night" (tod ≥ 210_000) | "afternoon" (≥ 150_000) | "day" (≥ 45_000) | "morning"
bedtime = tod ≥ 198_000
hh    = 5 + 14·tod/210_000            (tod < 210_000)
      = 19 + 10·(tod − 210_000)/30_000 (selain itu)
clock = "HH:MM", HH = floor(hh) mod 24, MM = floor(frac(hh)·6)·10, dua digit
```

### 5.5 Kebutuhan dan skor (`needs()`)

Untuk setiap tanaman (urutan 5.3): kosong → `sow`; tahap 3 → `harvest`; tidak basah → `water`. Untuk setiap tempat pakan yang tidak kenyang → `feed`/`fish`.

- `u = max(0, (T − since)/1000) × bobot`, `d = |x − robot.x| + |y − robot.y|`.
- Urutkan berdasarkan `u` turun, lalu `d` naik. Pengurutan harus **stabil**, karena kalau `u` dan `d` sama, urutan asli dipertahankan (`sort_by` di Rust sudah stabil).
- Label: `sow {bed} (x,y)`, `harvest {type} (x,y)`, `water {type} (x,y)`, `feed {chickens|cows|fish} (x,y)`.

### 5.6 Keputusan guru

```
kalau bedtime                       → sleep
kalau bag ≥ 6                       → deposit
top = needs()[0]
kalau top ada:
    top water  dan tank == 0        → refill_water
    top feed/fish dan feed == 0     → deposit
    selain itu                      → water | sow | harvest | feed  ke (top.x, top.y)
kalau tidak ada kebutuhan:
    bag > 0                         → deposit
    tank < 6                        → refill_water
    selain itu                      → wait
```

Dipakai untuk: mode `mock`, cadangan saat model gagal atau terlambat, dan label pembanding di log.

### 5.7 Rute guru

1. `goals = goal_cells(target)`. Kalau robot sudah di salah satunya → rute kosong.
2. BFS dari semua `goals` sekaligus → `dist` setiap sel ke sel tujuan terdekat.
3. Dari posisi robot, setiap langkah pilih tetangga dengan `dist − 1`. Pilih yang menghasilkan **belokan paling sedikit** sampai tujuan, dengan biaya belok 1 kalau arahnya berbeda dari langkah sebelumnya (langkah pertama tanpa biaya). Seri → urutan `up, down, left, right`. Lihat `route()` di `farm_env.py`, rekursi `best(cell, last)` dengan memo.
4. Gabungkan langkah searah: `[("right",14),("down",6)]` → teks `right 14, down 6`.

### 5.8 Pemeriksa rute (`check_route`)

| Langkah | Gagal → alasan |
|---|---|
| Teks kosong = tidak bergerak. Selain itu dipisah `,`, setiap bagian di-trim, harus tepat 2 kata: arah (`up/down/left/right`) dan angka ≥ 1 | `bad_format` |
| Jalankan langkah demi langkah dari posisi robot; setiap sel harus bisa dilalui | `blocked` |
| Sel terakhir harus ada di `goal_cells(target)` | `not_adjacent` |

### 5.9 Syarat aksi (`action_ok`)

| Tool | Target | Syarat | Alasan kalau gagal |
|---|---|---|---|
| `water` | (x,y) | Tanaman ada, tidak basah, tahap < 3; tank > 0 | `target_not_dry_crop`, `no_water` |
| `sow` | (x,y) | Tanah kosong | `target_not_empty_soil` |
| `harvest` | (x,y) | Tanaman tahap 3; bag < 6 | `target_not_ripe`, `basket_full` |
| `feed` | (x,y) | Tempat pakan lapar; feed > 0 | `target_not_hungry`, `no_feed` |
| `refill_water` | sumur | – | – |
| `deposit` | pintu gudang | – | – |
| `sleep` | pintu rumah | bedtime | `not_bedtime` |
| `wait` | – | – | – |

### 5.10 Efek aksi (`apply`, setelah durasi aksi selesai)

| Aksi | Efek |
|---|---|
| `water` | `wet = true`, `grow_at = T + U(7.000, 11.000)`, tank −1 |
| `sow` | `type = bed`, tahap 0, `wet = false`, `since = T` |
| `harvest` | `type = null`, `since = T`, bag +1 |
| `feed` | `full = true`, `empty_at = T + U(24.000, 32.000)` untuk ikan / `U(18.000, 26.000)` untuk ternak, feed −1 |
| `refill_water` | tank = 6 |
| `deposit` | bag = 0, feed = 3 |
| `sleep` | `inside = true`, `mode = sleep` |

Setelah aksi (kecuali `sleep`): `mode = think`, `until = T + 200`. Efek diperiksa ulang saat diterapkan, karena keadaan bisa berubah selama robot berjalan. Kalau syaratnya sudah tidak terpenuhi, aksi tidak berefek.

### 5.11 Setiap tick (40 ms waktu-kebun)

1. `T += 40`.
2. Tanaman basah, tahap < 3, dan `T ≥ grow_at` → tahap +1, `wet = false`, `since = T`.
3. Tempat pakan kenyang dan `T ≥ empty_at` → `full = false`, `since = T`.
4. Robot:
   - `sleep`: kalau `tod < 100.000` → bangun: `inside = false`, `mode = think`, `until = T + 400`.
   - `think`: kalau `T ≥ until` dan belum ada permintaan keputusan → **minta keputusan** (bagian 7).
   - `walk`: setiap 170 ms pindah satu sel di `path`. Sebelum pindah, kalau `bedtime` dan tujuan bukan `sleep` → batalkan (`mode = think`, `until = T`). Jalan habis → `mode = act` selama durasi aksi.
   - `act` selesai → `apply`.

Tick dijalankan dengan `tokio::time::interval(40 ms)`: waktu kebun selalu sama dengan waktu nyata, karena satu kebun disiarkan ke semua penonton. Kalau tertinggal, kejar dengan beberapa tick sekaligus (maks 25 per interval) supaya waktu kebun tidak melambat saat CPU sibuk.

---

## 6. Teks untuk model kebun (harus byte-identik)

Model dilatih dengan teks dari `farm_data.py`. Satu karakter berbeda saja berarti model melihat input yang belum pernah dilatih.

### 6.1 System prompt dan tools

- Diambil **apa adanya** dari `prompts/farm/spec.json` (`system_prompt`, `tools`). Jangan diketik ulang di kode.
- Test memastikan `prompts/farm/spec.json` sama dengan `fixtures/golden_farm/spec.json`.

### 6.2 Prompt keadaan kebun (pesan `user`)

Baris dipisah `\n`, tanpa `\n` di akhir:

```
Robot at ({x},{y}). Water {tank}/6, feed {feed}/3, basket {bag}/6. Day {day}, {clock}, {phase}.
It is getting dark: time to go home.              ← hanya kalau bedtime
Needs (score = seconds waiting x weight):         ← kalau ada kebutuhan
  1. {label}, score {u:.1}                        ← maks 5 baris, diawali 2 spasi
Needs: none.                                      ← kalau tidak ada kebutuhan
```

Contoh nyata:

```
Robot at (6,10). Water 3/6, feed 3/3, basket 0/6. Day 1, 08:00, day.
Needs (score = seconds waiting x weight):
  1. water wheat (5,8), score 14.8
  2. water corn (2,5), score 14.1
  3. harvest wheat (8,9), score 12.8
  4. harvest wheat (8,8), score 12.7
  5. feed fish (17,11), score 12.3
```

Skor ditulis satu angka desimal (`format!("{:.1}", u)`). Golden test (`states.json`) membuktikan pembulatannya sama dengan Python.

### 6.3 Request ke model

```json
{
  "model": "farm-lfm2.5-350m",
  "messages": [
    {"role": "system", "content": "<spec.system_prompt>"},
    {"role": "user", "content": "<prompt 6.2>"}
  ],
  "tools": "<spec.tools>",
  "tool_choice": "auto",
  "temperature": 0,
  "max_tokens": 96,
  "stream": false
}
```

Tidak ada riwayat. Setiap keputusan hanya berisi dua pesan ini.

### 6.4 Membaca respons

1. **Utama:** `choices[0].message.tool_calls[0]`. `function.name` = nama tool. `function.arguments` = string JSON (`{"x": 5, "y": 8, "route": "left 5, up 3, right 4"}`).
2. **Cadangan:** kalau `tool_calls` kosong, cari panggilan gaya Python di `content`, misalnya `water(x=5, y=8, route='left 5, up 3, right 4')`. Catat `format_fallback = true`.
   - Hasil evaluasi menunjukkan model menulis string dengan **kutip tunggal** (`route='…'`). Parser wajib menerima kutip tunggal maupun ganda.
   - Angka boleh datang sebagai `5` atau `"5"`. Terima keduanya.
3. **Kalimat rencana** = isi `content` sebelum tool call (tanpa token khusus `<|tool_call_start|>` dan sejenisnya), di-trim. Boleh kosong.

---

## 7. Siklus satu keputusan

```
robot think & T ≥ until
  → event `thinking`
  → bangun prompt 6.2 dari keadaan SAAT INI
  → ambil izin semaphore kebun (FARM_LLM_MAX_CONCURRENCY)
  → panggil model (timeout FARM_LLM_TIMEOUT_MS), batas tunggu FARM_DECISION_DEADLINE_MS
  → validasi (7.2) → mulai tugas → event `decision`
```

### 7.1 Selama menunggu model

Robot diam dalam mode `think` (frontend menampilkan gelembung berpikir). Dunia tetap berjalan: tanaman tumbuh, ternak lapar.

Kalau keadaan berubah selama menunggu (misalnya hari menjadi gelap), jawaban model tetap divalidasi terhadap **keadaan saat jawaban tiba**. Aturan validasi 7.2 menangani perubahan ini.

### 7.2 Validasi dan cadangan

| Urutan | Cek | Kalau gagal | `source` / catatan |
|---|---|---|---|
| 1 | Jawaban tiba sebelum batas tunggu | Pakai keputusan guru | `teacher_timeout` |
| 2 | Bisa dibaca (6.4) dan nama tool salah satu dari 8 | Pakai keputusan guru | `teacher_invalid`, reason `bad_tool` |
| 3 | Argumen lengkap: `x`, `y` bilangan bulat untuk 4 tool bertarget; `route` string | Pakai keputusan guru | `teacher_invalid`, reason `bad_target` |
| 4 | `action_ok` (5.9) | Pakai keputusan guru | `teacher_invalid`, reason dari 5.9 |
| 5 | `check_route` (5.8) | **Aksi model tetap dipakai**, rute diganti rute guru ke target yang sama | `model`, `route_corrected = true` |
| – | Semua lulus | Jalankan apa adanya | `model` |

Jawaban yang datang setelah batas tunggu dibuang, tapi tetap dicatat di Mongo untuk analisis.

### 7.3 Mode `mock`

`FARM_LLM_MODE=mock`: semua keputusan dari guru, dengan kalimat dari template `THOUGHTS` di `farm_data.py`. Mode ini bisa dipakai frontend sejak sekarang, sebelum server model kebun siap.

---

## 8. API untuk frontend

Prefix `/api/farms`. Error, session (`X-Session-Id`), CORS, dan rate limit sama dengan v1.

| Method | Path | Fungsi |
|---|---|---|
| `GET` | `/api/farms` | `shared`: info kebun `main`. `per_session`: kebun milik session |
| `POST` | `/api/farms` | Hanya `per_session`: buat kebun baru → `201` + snapshot |
| `GET` | `/api/farms/{id}` | Snapshot terbaru |
| `GET` | `/api/farms/{id}/stream` | SSE live |
| `POST` | `/api/farms/{id}/stop` | Hanya `per_session`, pemilik session |
| `POST` | `/api/farms/{id}/reset` | Kebun baru di id yang sama. `shared`: wajib header `X-Admin-Key` (= env `ADMIN_KEY`) |

### 8.1 Snapshot

```json
{
  "id": "main", "mode": "shared", "status": "running",
  "width": 24, "height": 15, "map": [[0, 1, …], …],
  "time": {"T": 123480, "day": 1, "clock": "13:10", "phase": "day", "bedtime": false},
  "robot": {"x": 3, "y": 4, "mode": "think", "inside": false, "tank": 6, "feed": 3, "bag": 0},
  "crops": [{"x": 2, "y": 5, "bed": "corn", "type": "corn", "stage": 2, "wet": true}, …],
  "feeders": [{"name": "chickens", "x": 14, "y": 5, "full": true}, …],
  "needs": [{"label": "water wheat (5,8)", "score": 14.8}, …],
  "stats_today": {"water": 12, "sow": 3, "harvest": 7, "feed": 2, "refill_water": 2, "deposit": 1}
}
```

`map` memakai kode angka yang sama dengan panel observasi di HTML kebun. Cukup dikirim di snapshot pertama.

### 8.2 Event SSE

| Event | Data | Untuk frontend |
|---|---|---|
| `snapshot` | 8.1 | Pertama kali tersambung atau setelah reset |
| `clock` | `{T, day, clock, phase, bedtime}` | Setiap 1 detik waktu nyata |
| `thinking` | `{call}` | Gelembung berpikir |
| `decision` | `{call, source, thought, tool, target, route, route_corrected, latency_ms}` | Panel "sekarang" dan log |
| `step` | `{x, y, t_ms}` | Gerakkan robot satu sel |
| `act` | `{tool, target, dur_ms}` | Animasi kerja |
| `crop` | `{x, y, type, stage, wet}` | Setiap tanaman berubah (tumbuh, disiram, ditanam, dipanen) |
| `feeder` | `{name, full}` | Ternak lapar atau kenyang |
| `robot` | `{tank, feed, bag, mode, inside}` | Setiap isi robot berubah |
| `needs` | `[{label, score}]` maks 5 | Setiap keputusan dan setiap 2 detik |
| `day_end` | ringkasan hari (10.3) | Pergantian hari |
| `paused` / `resumed` | `{}` | `FARM_PAUSE_WHEN_IDLE` |

Keep-alive `: ping` setiap 15 detik. Penyambungan ulang dengan `Last-Event-ID` sama seperti v1 (buffer maks 2.000 event terakhir per kebun). Kalau id sudah tidak ada di buffer, kirim `snapshot` baru.

---

## 9. Kontrak dengan server model kebun

Server ini dijalankan oleh repo model (tidak dibuat di backend), tapi backend bergantung padanya:

```bash
llama-server -m farm-q8_0.gguf --alias farm-lfm2.5-350m \
  --host 127.0.0.1 --port 4011 --jinja \
  -c 4096 -np 2 -t 2 --temp 0
```

- **Tanpa** `--chat-template-kwargs`, karena itu khusus Qwen.
- File: `farm-q8_0.gguf` (379 MB) atau `farm-q4_k_m.gguf` (229 MB), keduanya di repo HF.
- **RAM berdua:** Qwen Maze Q8_0 ±1,0–1,2 GB + LFM Kebun Q8_0 ±0,45–0,6 GB. Ukur dengan kedua server aktif sebelum rilis.
- **CPU berbagi.** Maze lebih sensitif terhadap latensi (pemain menunggu setiap langkah), sedangkan kebun punya cadangan guru. Kalau CPU penuh, turunkan `-t` server kebun lebih dulu.
- Backend mengecek `GET http://127.0.0.1:4011/health` setiap 10 detik. Selama model kebun mati, kebun tetap berjalan dengan guru (`source = teacher_timeout`), dan `/health` backend melaporkan `farm_llm: down`.
- **Wajib dicek sebelum produksi:** llama-server benar-benar mengembalikan `tool_calls` terstruktur dari output gaya Python LFM (termasuk kutip tunggal). Kalau ternyata `tool_calls` kosong dan panggilan ada di `content`, parser cadangan 6.4 menanganinya, tapi `format_fallback` akan selalu `true` di log.

---

## 10. MongoDB

### 10.1 `farm_instances`

```json
{ "_id": "main", "mode": "shared", "status": "running",
  "created_at": ISODate, "updated_at": ISODate,
  "state": { "T": 123480.0, "crops": […], "feeders": […], "robot": {…}, "stats": {…} } }
```

- Disimpan setiap `FARM_SNAPSHOT_SEC` dan saat shutdown.
- Saat backend start, kebun `main` **dilanjutkan** dari snapshot ini (bukan mulai ulang). Robot yang sedang berjalan atau bekerja dikembalikan ke `think`.

### 10.2 `farm_decisions` (kalau `FARM_STORE_DECISIONS=true`)

```json
{ "farm_id": "main", "call": 1532, "T": 123480.0, "day": 1, "ts": ISODate,
  "prompt": "Robot at (6,10). …",
  "response_content": "…", "model_tool": "water", "model_args": {…},
  "source": "model", "reason": "ok", "route_corrected": false, "format_fallback": false,
  "teacher": { "tool": "water", "args": {…} },
  "latency_ms": 840 }
```

Indeks: `{farm_id: 1, ts: -1}`, TTL `ts` sesuai `DATA_TTL_DAYS`.

Field `teacher` sengaja disimpan: setiap baris adalah **pasangan soal + kunci jawaban dari situasi nyata**. Baris yang jawaban modelnya berbeda dari guru adalah bahan terbaik untuk training versi berikutnya (metode DAgger).

### 10.3 `farm_days`

```json
{ "farm_id": "main", "day": 12, "started_at": ISODate, "ended_at": ISODate,
  "tasks": {"water": 31, "sow": 6, "harvest": 22, "feed": 8, "refill_water": 5, "deposit": 3, "sleep": 1, "wait": 0},
  "decisions": 77, "by_source": {"model": 75, "teacher_timeout": 2, "teacher_invalid": 0},
  "route_corrected": 0, "format_fallback": 0,
  "latency_ms": {"avg": 900, "p95": 1800} }
```

Ini angka mutu utama, setara `guard_refusals` di Maze.

---

## 11. Pengujian

### 11.1 Golden test kebun (wajib, memblokir rilis)

`export_golden_farm.py` dijalankan sekali di folder yang berisi `farm_env.py` dan `farm_data.py` **dari repo HF** (versi yang dipakai training), lalu hasilnya disalin ke `fixtures/golden_farm/`:

```bash
python export_golden_farm.py --out fixtures/golden_farm
```

| File | Isi | Yang diuji di Rust |
|---|---|---|
| `spec.json` | system prompt + 8 tools | Sama byte per byte dengan `prompts/farm/spec.json` |
| `routes.json` | Rute guru dari **setiap** sel yang bisa dicapai (191) ke **setiap** target (38) = 7.258 rute | `route()` + `route_text()` menghasilkan teks yang sama persis |
| `states.json` | 350 keadaan kebun (acak, tanpa kebutuhan, cakupan rute) | Lihat di bawah |

Untuk setiap keadaan di `states.json`, Rust memuat `state` lalu membandingkan:
1. `prompt` (6.2): **sama byte per byte**.
2. `day`, `clock`, `phase`, `bedtime`: sama.
3. `needs`: urutan, `k`, `x`, `y`, `d`, `label` sama; `u` selisih < 1e-9.
4. Keputusan guru (`tool`, `args`, `why`, `target`): sama.
5. Setiap `checks[i]`: hasil `action_ok` dan `check_route` (beserta alasan dan jumlah langkah) sama.

### 11.2 Test lain

| Test | Isi |
|---|---|
| Parser 6.4 | Format JSON, gaya Python dengan kutip tunggal dan ganda, angka sebagai string, tanpa tool call, nama tool tak dikenal |
| Validasi 7.2 | Setiap baris tabel menghasilkan `source` dan `reason` yang benar |
| `e2e_farm_mock.rs` | Satu kebun `mock` selama 3 hari, dengan interval tick dipercepat khusus untuk test: robot selalu di sel yang bisa dilalui, isi tangki/pakan/keranjang tidak pernah keluar batas, robot tidur dan bangun setiap hari, tugas per hari di kisaran guru Python (±67 di `farm_env`), dan event SSE berurutan |
| Snapshot | Simpan, restart, lanjut: `T`, tanaman, dan robot sama |
| Batas tunggu | Model palsu yang lambat → `teacher_timeout`, robot tetap bekerja |
| Beban | Kebun `shared` + 50 penonton SSE + 5 game Maze mock bersamaan: tidak ada event tertunda > 1 detik |

### 11.3 Definition of done

- Golden test Maze (v1) dan Kebun (v2) lulus, plus `cargo clippy -- -D warnings` dan `cargo fmt --check`.
- Frontend kebun berjalan penuh dengan `FARM_LLM_MODE=mock`, lalu berganti ke `http` tanpa perubahan kode.
- Di VPS, dengan server model kebun aktif, satu hari kebun penuh menghasilkan `by_source.model` ≥ 95% dan `route_corrected` ≤ 2.

---

## 12. Non-fungsional

| Aspek | Requirement |
|---|---|
| CPU backend | Tick kebun murah (32 tanaman + 3 tempat pakan). Satu kebun < 1% CPU di luar panggilan model |
| RAM backend | Tetap < 100 MB dengan kebun `shared` + 20 game Maze |
| Shutdown | Simpan snapshot kebun, lalu perilaku v1 untuk Maze |
| Log | Setiap baris memuat `farm_id`. Prompt tidak ditulis ke log (sudah ada di Mongo) |
| Observabilitas | Setiap menit: latensi model kebun, persentase `source`, `route_corrected`, `format_fallback`, jumlah penonton |

---

## 13. Di luar cakupan

- Pemain berinteraksi langsung dengan kebun (menanam, memberi perintah).
- Lebih dari satu robot dalam satu kebun.
- Peta kebun yang bisa berubah (model hanya hafal peta ini).
- Penjadwalan prioritas antara permintaan Maze dan Kebun di CPU yang sama, selain pengaturan `-t` dan `-np`.

---

## Lampiran A — Hasil evaluasi model kebun (patokan)

Dari notebook training (`farm_train_colab.ipynb`, cell 15):

```
SEMUA RUTE (1597 soal): format_ok 100.0% | tool_valid 100.0% | same_target 100.0% | action_ok 100.0% | route_ok 99.9% | route_optimal 99.8% | exact 99.7%
KEADAAN ACAK (300 soal): format_ok 100.0% | tool_valid 100.0% | same_target 100.0% | action_ok 100.0% | route_ok 96.0% | route_optimal 96.0% | exact 96.0%
HARI 1: model 67 tugas, guru 67 tugas | panggilan 77 | rute dikoreksi 0 | pakai guru 0
HARI 2: model 67 tugas, guru 67 tugas | panggilan 77 | rute dikoreksi 0 | pakai guru 0
```

Catatan:
- Rute yang salah di keadaan acak berasal dari posisi robot yang jarang dalam permainan normal, misalnya (5,0), (0,1), (23,11), dan (13,14). Kebanyakan saat pulang tidur dari tengah jalan.
- Di produksi, kasus ini ditangani validasi 7.2 baris 5 (`route_corrected`).
- Kalau angka `route_corrected` di `farm_days` ternyata sering muncul, latih ulang dengan `SLEEP_REPEATS = 3`, ditambah baris `farm_decisions` yang dikoreksi sebagai data tambahan.

## Lampiran B — `export_golden_farm.py`

Disertakan sebagai file terpisah. Butuh `farm_env.py` dan `farm_data.py` di folder yang sama, tanpa library tambahan. Hasil uji saya: `routes.json` berisi 7.258 rute (semuanya terjangkau), `states.json` berisi 350 keadaan, dan `golden_farm.zip` berukuran ±485 KB.