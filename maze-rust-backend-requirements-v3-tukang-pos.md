# Maze AI — Requirement Backend Rust v3: Modul Tukang Pos (Penyaring Pesan)

> Versi 3 · 19 Desember 2026
> Dokumen ini **menambah** modul Tukang Pos ke backend Rust `maze-api`. Isi v1 (Maze) dan v2 (Kebun) tetap berlaku dan tidak berubah.
> Model: [`laskar-ks/spam-gemma3-270m`](https://huggingface.co/laskar-ks/spam-gemma3-270m) (fine-tune `google/gemma-3-270m-it`), dijalankan oleh **repo model terpisah** di `127.0.0.1:4012` (lihat `spam-model-server-requirements.md`).
> Acuan perilaku: `spam_data.py` di repo HF tersebut + `golden_spam.json` (bagian 13). **Kalau dokumen ini dan kode Python berbeda, kode Python yang benar.**
> File pendamping: `random_messages_en.json` (157 teks acak bahasa Inggris), `golden_spam.json`, `export_golden_spam.py`.

---

## 1. Ringkasan

| | Kebun (v2) | Tukang Pos (v3, dokumen ini) |
|---|---|---|
| Dunia | Kebun bersama yang terus hidup | **Satu ban berjalan bersama**: pesan lewat satu per satu, robot memutuskan AMAN atau SPAM |
| Input model | Keadaan kebun | **Satu pesan pendek** (teks saja, tanpa nama pengirim) |
| Output model | Kalimat + tool call | Satu baris `spam | phishing` / `ham | none` + **P(spam)** dari logprobs token pertama |
| Sumber pesan | – | (1) **antrian pesan pengguna**, FIFO, selalu didahulukan; (2) **teks acak** dari `random_messages_en.json` kalau antrian kosong |
| Panggilan model | Per keputusan | **Satu kali per pesan**, hasilnya di-broadcast ke semua penonton lewat SSE |
| Penyimpanan | MongoDB | **Tidak ada.** Tidak ada Mongo, tidak ada file, tidak ada log berisi teks pesan |
| Model | LFM2.5-350M di `:4011` | Gemma 3 270M di `:4012` |

Prinsip utama:

1. **Server yang memegang ban berjalan** (server-authoritative), sama seperti kebun `shared`. Frontend hanya menggambar event SSE.
2. **Satu pesan = satu panggilan model**, berapa pun jumlah penonton. Hasil yang sama dikirim ke semua browser, termasuk teks pesan yang ditulis pengguna lain.
3. **FIFO murni** untuk pesan pengguna: urut berdasarkan waktu diterima server.
4. **Tidak ada yang disimpan permanen.** Pesan pengguna hanya hidup di memori sampai selesai ditampilkan (plus riwayat pendek, bagian 11). Restart backend = semua hilang.

---

## 2. Arsitektur

```
Browser (Maze + Kebun + Tukang Pos)
   │ HTTPS  REST + SSE
   ▼
Caddy / Nginx (:443)
   ▼
maze-api (Rust)  127.0.0.1:8080
   ├─ modul maze  ──► llama-server 127.0.0.1:4010  (Qwen, Maze)
   ├─ modul farm  ──► llama-server 127.0.0.1:4011  (LFM, Kebun)
   └─ modul post  ──► llama-server 127.0.0.1:4012  (Gemma, Tukang Pos)   ← repo model terpisah

MongoDB: dipakai Maze dan Kebun saja. Modul post TIDAK menerima handle Mongo.
```

- Satu binary, tiga modul. Klien LLM memakai trait `LlmClient` dari v1 dengan instance ketiga.
- Nama modul di kode: `post` (Tukang Pos). Prefix API: `/api/post`. Prefix env: `POST_`.

---

## 3. Alur ban berjalan

### 3.1 Siklus satu pesan

```
            ┌───────────── antrian pengguna (FIFO) ─────────────┐
POST /messages ─► [u3][u2][u1] ──┐                               │
                                 ▼                               │
                     pick(): antrian kosong? ──ya──► teks acak (shuffle bag)
                                 │ tidak
                                 ▼
                     klasifikasi (1× panggilan model, maks POST_DECISION_DEADLINE_MS)
                                 ▼
                     tunggu giliran tampil  ──►  event `item` ke SEMUA penonton
                                 ▼
                     tampil selama display_ms ──► pesan berikutnya
```

Status ban: `running`, `paused` (tidak ada penonton), `disabled`.

### 3.2 Aturan memilih pesan berikutnya (`pick`)

1. Kalau antrian pengguna tidak kosong → ambil **paling depan** (FIFO). Hapus dari antrian, kirim event `queue`.
2. Kalau kosong → ambil teks acak berikutnya dari **shuffle bag** (bagian 7).
3. Pesan pengguna yang kedaluwarsa (`POST_QUEUE_TTL_SEC`) dibuang diam-diam saat di-pick dan dilewati.

### 3.3 Waktu tampil

Frontend game membaca pesan **kata demi kata** lalu menampilkan cap. Supaya animasi pas, backend menentukan lama tampil setiap pesan:

```
display_ms = clamp(POST_ITEM_BASE_MS + jumlah_kata × POST_ITEM_PER_WORD_MS,
                   POST_ITEM_MIN_MS, POST_ITEM_MAX_MS)
jumlah_kata = jumlah potongan teks yang dipisah whitespace (sama dengan toks() di game: split(/\s+/))
```

Default: 4.000 + 230 × kata, dibatasi 5.000–12.000 ms. Pesan 15 kata ≈ 7,45 detik.

### 3.4 Prefetch (supaya tidak ada jeda menunggu model)

- Saat sisa waktu tampil pesan sekarang ≤ `POST_PREFETCH_MS` (default 2.000), backend menjalankan `pick()` + klasifikasi untuk pesan berikutnya.
- Hasilnya **ditahan** sampai pesan sekarang selesai, lalu event `item` dikirim tepat saat giliran tampil dimulai.
- Kalau model lebih lambat dari sisa waktu, pesan berikutnya tampil begitu hasil tersedia (paling lama `POST_DECISION_DEADLINE_MS`, setelah itu cadangan, bagian 8.6).
- Konsekuensi yang diterima: pesan pengguna yang masuk ketika prefetch sudah berjalan menunggu satu pesan lagi.
- Saat start atau `resumed`, `pick()` langsung dijalankan.

### 3.5 Jeda saat tidak ada penonton

Sama dengan kebun: kalau tidak ada koneksi SSE selama `POST_IDLE_PAUSE_SEC` (default 60), ban berhenti (`paused`): tidak ada `pick`, tidak ada panggilan model. Pesan yang sedang tampil diselesaikan dulu. Ban jalan lagi (`resumed`) saat ada penonton tersambung. Antrian tetap disimpan di memori selama jeda, tetap tunduk pada TTL.

### 3.6 Satu panggilan model dalam satu waktu

Klasifikasi ban berjalan **berurutan** (semaphore 1). Tidak ada endpoint klasifikasi lain di modul ini, jadi server model cukup `-np 1`.

---

## 4. Konfigurasi

| Variabel | Default | Arti |
|---|---|---|
| `POST_ENABLED` | `true` | Matikan modul tanpa mengganggu Maze/Kebun |
| `POST_LLM_MODE` | `http` | `http` = model di 4012, `mock` = klasifikasi aturan kata (bagian 9) |
| `POST_LLM_BASE_URL` | `http://127.0.0.1:4012/v1` | |
| `POST_LLM_MODEL` | `spam-gemma3-270m` | Harus sama dengan `--alias` server model |
| `POST_LLM_API_KEY` | kosong | Isi kalau server model memakai `LLAMA_API_KEY` |
| `POST_LLM_TIMEOUT_MS` | `6000` | Batas HTTP satu panggilan |
| `POST_DECISION_DEADLINE_MS` | `4000` | Lebih dari ini → cadangan (8.6) |
| `POST_LLM_TEMPERATURE` | `0` | Lihat 8.3. Hanya diganti ke `-1` kalau uji repo model mengharuskan |
| `POST_SPEC_PATH` | `./prompts/post/spec.json` | Salinan `spam_spec.json` dari repo HF (system prompt, kategori, `threshold`) |
| `POST_THRESHOLD` | kosong | Kosong = pakai `threshold` dari spec. Isi angka 0–1 untuk menimpa |
| `POST_RANDOM_PATH` | `./data/post/random_messages_en.json` | Teks acak (bagian 7) |
| `POST_ITEM_BASE_MS` / `POST_ITEM_PER_WORD_MS` | `4000` / `230` | 3.3 |
| `POST_ITEM_MIN_MS` / `POST_ITEM_MAX_MS` | `5000` / `12000` | 3.3 |
| `POST_PREFETCH_MS` | `2000` | 3.4 |
| `POST_IDLE_PAUSE_SEC` | `60` | 3.5 |
| `POST_MAX_CHARS` | `280` | Panjang maksimum pesan pengguna (karakter Unicode, bukan byte) |
| `POST_QUEUE_MAX` | `50` | Antrian penuh → `429 queue_full` |
| `POST_QUEUE_TTL_SEC` | `600` | Pesan yang menunggu lebih lama dibuang |
| `POST_MAX_PENDING_PER_SESSION` | `2` | Pesan menunggu per session |
| `POST_USER_COOLDOWN_SEC` | `10` | Jarak minimal antar kiriman satu session |
| `POST_IP_RATE_PER_MIN` | `6` | Batas kiriman per IP per menit |
| `POST_HISTORY` | `20` | Riwayat pesan terakhir di memori untuk snapshot. `0` = tanpa riwayat |
| `POST_SSE_REPLAY` | `100` | Event terakhir untuk `Last-Event-ID` |
| `POST_BLOCKLIST_PATH` | kosong | Opsional: daftar kata terlarang, satu per baris (bagian 6.3) |
| `ADMIN_KEY` | dari v2 | Untuk endpoint admin (10.1) |

`CORS_ORIGINS` dan `RUST_LOG` tetap dari v1. `MONGODB_*` **tidak** dipakai modul ini.

---

## 5. Struktur proyek tambahan

```
maze-api/
├─ prompts/post/spec.json              # salinan spam_spec.json dari HF
├─ data/post/random_messages_en.json   # teks acak (file pendamping)
├─ fixtures/golden_post/golden_spam.json
├─ src/post/
│  ├─ text.rs       # validasi input pengguna + clean_text (port spam_data.py)
│  ├─ prompt.rs     # SEMUA string yang dilihat model
│  ├─ parse.rs      # parse_answer + P(spam) dari logprobs
│  ├─ mock.rs       # klasifikasi aturan kata (bagian 9)
│  ├─ queue.rs      # antrian FIFO + batas per session/IP + TTL
│  ├─ random.rs     # shuffle bag teks acak
│  └─ belt.rs       # loop ban berjalan: pick, prefetch, display, pause
├─ src/http/post.rs                     # REST + SSE
└─ tests/
   ├─ golden_post.rs
   └─ e2e_post_mock.rs
```

---

## 6. Pesan dari pengguna

### 6.1 Validasi (urut)

| # | Aturan | Gagal → |
|---|---|---|
| 1 | Body JSON `{"text": string, "name"?: string}` | `400 bad_request` |
| 2 | Hapus karakter zero-width (U+200B, U+200C, U+200D, U+2060, U+FEFF). Ubah `\r\n` dan `\r` menjadi `\n` | – |
| 3 | Tolak karakter kontrol selain `\n` dan `\t` (kategori Unicode `Cc`) | `400 bad_text` |
| 4 | Trim. Kosong | `400 empty` |
| 5 | Panjang > `POST_MAX_CHARS` karakter (hitung `chars()`, bukan byte) | `400 too_long` |
| 6 | Mengandung kata di blocklist (6.3) | `422 message_rejected` |
| 7 | Cooldown session / batas IP | `429 rate_limited` + `retry_after_sec` |
| 8 | Pending session ≥ `POST_MAX_PENDING_PER_SESSION` | `429 too_many_pending` |
| 9 | Antrian penuh | `429 queue_full` |

Teks hasil langkah 2–4 adalah **teks yang ditampilkan** ke semua penonton. Teks untuk model dibuat dari teks ini dengan `clean_text` (8.1).

`name` opsional: 1–20 karakter, hanya huruf, angka, spasi, `_` dan `-`. Kalau kosong atau tidak valid → `"Pengunjung-XXXX"` (4 hex terakhir hash SHA-256 session id). Nama ikut di-broadcast.

### 6.2 Antrian

- Struktur: `VecDeque<QueuedMessage>` di belakang `Mutex`, nomor urut `u64` monoton saat diterima. FIFO berdasarkan nomor ini.
- `QueuedMessage { id, seq, text, name, session_hash, accepted_at }`. `id` = `"u_" + 12 karakter acak` (bukan turunan session).
- `POST` → `202 {"id", "position", "eta_ms"}`. `position` = 1 berarti pesan berikutnya yang di-pick. `eta_ms` = perkiraan kasar: sisa tampil sekarang + (position − 1) × 7.000.
- `DELETE /api/post/messages/{id}`: pemilik session boleh membatalkan selama masih di antrian → `204`. Sudah di-pick → `409 already_processing`.
- Event `queue` berisi **id dan jumlah saja**, tidak berisi teks. Teks baru terlihat oleh semua orang saat gilirannya tampil.

### 6.3 Karena pesan dilihat semua orang

- Frontend **wajib** menampilkan teks sebagai teks biasa: tanpa HTML, tanpa markdown, link **tidak** bisa diklik.
- Frontend wajib menampilkan pemberitahuan di dekat kotak kirim: "Pesanmu akan terlihat oleh semua pengunjung. Jangan tulis data pribadi."
- `POST_BLOCKLIST_PATH` opsional: kata terlarang (huruf kecil, satu per baris), dicocokkan per kata setelah teks di-lowercase. Daftarnya diisi pemilik situs.
- Endpoint admin `purge` (10.1) untuk menghapus pesan yang sudah terlanjur tampil dari semua layar.

---

## 7. Teks acak

File `random_messages_en.json` (pendamping, 157 pesan: 70 spam, 87 aman):

```json
{
  "version": 1, "lang": "en", "count": 157,
  "messages": [
    {"id": "r001", "text": "Congratulations! Your phone number was drawn ...", "truth": "spam", "category": "scam"},
    {"id": "r071", "text": "Mom, I got an A on my science project!", "truth": "ham", "category": "none"}
  ]
}
```

- `truth` dan `category` adalah **kunci jawaban** untuk statistik. **Tidak** dikirim ke model.
- **Shuffle bag**: acak urutan semua pesan, ambil satu per satu sampai habis, lalu acak lagi. Pesan pertama bag baru tidak boleh sama dengan pesan terakhir bag sebelumnya.
- Isi file boleh ditambah atau diganti tanpa ubah kode. Divalidasi saat start: `id` unik, `text` 1–280 karakter, `truth` ∈ {spam, ham}, `category` ∈ kategori spec. Gagal → backend tidak start (pesan error jelas).
- File dibaca sekali saat start. Tidak ada penyimpanan lain.

---

## 8. Teks untuk model (harus byte-identik)

### 8.1 `clean_text` (port persis `spam_data.clean_text`)

Urutan:

1. Ganti setiap `\r` dengan satu spasi.
2. Trim whitespace di awal dan akhir (definisi `str.strip()` Python; teks sudah lolos 6.1 sehingga tidak ada karakter kontrol aneh).
3. Ganti setiap rangkaian spasi/tab (`[ \t]+`) dengan satu spasi. Spasi di sebelah `\n` **tidak** dihapus (`"a \n b"` tetap).
4. Ganti 3 atau lebih `\n` berurutan dengan tepat 2 `\n`.
5. Potong ke 600 **karakter Unicode** pertama (bukan byte). Tidak di-trim lagi setelah dipotong.

User content = `"Message:\n" + clean_text(teks)`. Semua kasus di `golden_spam.json` → `clean_cases` wajib cocok byte-per-byte.

### 8.2 System prompt

`spec.system_prompt` dari `prompts/post/spec.json`, apa adanya. Golden test membandingkannya dengan `golden_spam.json` → `system_prompt`.

### 8.3 Request ke model

```json
{
  "model": "spam-gemma3-270m",
  "messages": [
    {"role": "system", "content": "<spec.system_prompt>"},
    {"role": "user", "content": "Message:\n<clean_text(teks)>"}
  ],
  "temperature": 0,
  "max_tokens": 8,
  "logprobs": true,
  "top_logprobs": 10,
  "stream": false
}
```

- Tanpa riwayat, tanpa `tools`.
- Chat template Gemma tidak punya peran `system`; template di GGUF menggabungkannya ke pesan user, sama persis dengan saat training. Backend **tetap** mengirim peran `system`.
- `temperature`: dokumentasi llama-server menyebut, pada mode greedy, peluang token tetap dihitung dengan softmax biasa dari logits. Uji di repo model (bagian 9 dokumen repo model) memastikan angkanya tidak jadi 0/1 semua. Kalau ternyata begitu, set `POST_LLM_TEMPERATURE=-1`.

### 8.4 Membaca respons

1. `text = choices[0].message.content` → `parse_answer(text)` (port persis `spam_data.parse_answer`):
   - lowercase + trim, lalu regex `^\s*(spam|ham)\s*(?:\|\s*([a-z]+))?` di awal teks.
   - Tidak cocok → `(None, None)`.
   - `ham` → `("ham", "none")`.
   - `spam` → kategori kalau termasuk `scam|phishing|promo|gambling|loan`, selain itu `"scam"`.
   - Semua kasus di `parse_cases` wajib cocok (termasuk keanehan seperti `"spamming | promo"` → `("spam", "scam")`).
2. `top = choices[0].logprobs.content[0].top_logprobs` (token **pertama** jawaban). Cari entri pertama yang `token.trim().to_lowercase()` = `"spam"` (→ `ls`) dan = `"ham"` (→ `lh`):
   - keduanya ada → `p_spam = 1 / (1 + exp(lh − ls))`
   - hanya `spam` → `1.0`; hanya `ham` → `0.0`; tidak ada keduanya → `None`
   - Semua kasus di `logprob_cases` wajib cocok (toleransi 1e-6).

### 8.5 Keputusan

```
threshold = POST_THRESHOLD atau spec.threshold
kalau p_spam ada:      verdict = p_spam ≥ threshold ? "spam" : "ham"
kalau p_spam None
  dan label teks ada:  verdict = label teks, p_missing = true
kalau keduanya None:   → cadangan (8.6), reason "bad_output"

category = verdict == "ham"                         → "none"
           verdict == "spam" dan label teks "spam"  → kategori teks
           verdict == "spam" dan label teks lain    → null   (frontend: "spam (kategori ?)")
```

`verdict` mengikuti **P(spam)**, bukan teks, karena ambang dipilih dari P(spam) di notebook (ambang dengan presisi ≥ 98%).

### 8.6 Cadangan

| Kondisi | Tindakan | `source` |
|---|---|---|
| Tidak ada jawaban sebelum `POST_DECISION_DEADLINE_MS` | Klasifikasi mock (bagian 9) | `fallback`, reason `timeout` |
| HTTP error / server model mati | Mock, tanpa menunggu deadline kalau health = down | `fallback`, reason `llm_down` |
| Jawaban tidak terbaca (8.5) | Mock | `fallback`, reason `bad_output` |
| Normal | – | `model` |

Ban **tidak pernah berhenti** karena model. Jawaban model yang datang setelah deadline dibuang.

---

## 9. Mode mock

`POST_LLM_MODE=mock` (dan cadangan 8.6) memakai aturan kata yang sederhana dan deterministik, persis seperti `mock_classify` di `export_golden_spam.py`:

1. `t = clean_text(teks).lowercase()`, `words` = himpunan potongan `[a-z0-9]+`.
2. `score = |words ∩ spam_words| + (1 kalau domain_regex cocok)`. Daftar kata dan regex ada di `golden_spam.json` → `mock_rule`.
3. `score < 2` → `ham`, `p_spam = min(0.45, 0.05 + 0.2 × score)`.
4. Selain itu `spam`, `p_spam = min(0.95, 0.15 + 0.2 × score)`, kategori = aturan pertama di `category_rules` yang katanya ada di `words`, selain itu `scam`.

Akurasi mock di teks acak ±69%, cukup untuk mengembangkan frontend sebelum server model siap. Semua kasus `mock_cases` wajib cocok.

---

## 10. API untuk frontend

Prefix `/api/post`. Format error, session (`X-Session-Id`), dan CORS sama dengan v1.

| Method | Path | Fungsi |
|---|---|---|
| `GET` | `/api/post` | Snapshot (10.2) |
| `GET` | `/api/post/stream` | SSE live (10.3) |
| `POST` | `/api/post/messages` | Kirim pesan → `202 {id, position, eta_ms}` |
| `DELETE` | `/api/post/messages/{id}` | Batalkan pesan sendiri yang masih menunggu |

### 10.1 Admin (header `X-Admin-Key` = `ADMIN_KEY`; kosong = dimatikan)

| Method | Path | Fungsi |
|---|---|---|
| `POST` | `/api/post/admin/clear-queue` | Kosongkan antrian → event `queue` |
| `POST` | `/api/post/admin/purge` | Hapus riwayat + buffer replay, lewati pesan yang sedang tampil → event `purge` (frontend menghapus semua pesan di layar) |

### 10.2 Snapshot

```json
{
  "status": "running",
  "threshold": 0.46,
  "categories": {"scam": "penipuan", "phishing": "pancingan data", "promo": "iklan",
                 "gambling": "judi", "loan": "pinjol", "none": "aman"},
  "current": { "...": "item (10.4)", "elapsed_ms": 2310 },
  "history": [ "item terbaru dulu, maks POST_HISTORY" ],
  "queue": {"length": 3, "ids": ["u_k2…", "u_9f…", "u_a1…"]},
  "stats": { "...": "10.5" },
  "limits": {"max_chars": 280, "cooldown_sec": 10, "max_pending": 2}
}
```

### 10.3 Event SSE

| Event | Data | Kapan |
|---|---|---|
| `snapshot` | 10.2 | Pertama tersambung, setelah `purge`, atau `Last-Event-ID` sudah tidak ada di buffer |
| `item` | 10.4 | Pesan mulai tampil di ban |
| `queue` | `{length, ids}` | Antrian berubah (masuk, di-pick, dibatalkan, kedaluwarsa, dikosongkan) |
| `stats` | 10.5 | Setelah setiap `item` |
| `paused` / `resumed` | `{}` | 3.5 |
| `purge` | `{}` | Admin purge |

Keep-alive `: ping` setiap 15 detik. `id` event naik monoton; penyambungan ulang dengan `Last-Event-ID` dari buffer `POST_SSE_REPLAY`.

### 10.4 Item

```json
{
  "id": "u_k2f91ab0c3d4",
  "seq": 1832,
  "origin": "user",
  "name": "Pengunjung-3fa2",
  "text": "Your parcel is on hold, pay the fee at parcel-fee.site",
  "words": 10,
  "display_ms": 6300,
  "shown_at": "2026-12-19T03:12:44.120Z",
  "result": {
    "verdict": "spam",
    "p_spam": 0.973,
    "category": "phishing",
    "category_id": "pancingan data",
    "source": "model",
    "reason": null,
    "p_missing": false,
    "latency_ms": 412
  },
  "truth": null
}
```

- `origin`: `"user"` atau `"random"`. Untuk `random`, `name` = `null` dan `truth` = `{"label": "spam", "category": "phishing"}` dari JSON, supaya frontend bisa menampilkan "robot benar/salah".
- Pesan pengguna tidak punya kunci jawaban (`truth: null`).
- Frontend mengatur animasi: kata demi kata selama `display_ms`, jarum meteran ke `p_spam`, cap di akhir.

### 10.5 Statistik (memori saja, hilang saat restart)

```json
{"since": "2026-12-19T01:00:00Z", "items": 512, "user_items": 37,
 "by_source": {"model": 509, "fallback": 3},
 "random_scored": 470, "random_correct": 455, "random_accuracy": 0.968,
 "spam_shredded": 201, "ham_delivered": 311, "avg_latency_ms": 380}
```

`random_accuracy` hanya menghitung item `random` dengan `source = model`.

---

## 11. Privasi dan apa yang ada di memori

**Tidak disimpan ke mana pun:** tidak ada koleksi Mongo, tidak ada file, tidak ada log berisi teks atau nama.

Yang hidup di memori, semuanya hilang saat restart:

| Data | Batas | Dihapus kapan |
|---|---|---|
| Antrian pengguna | `POST_QUEUE_MAX`, TTL `POST_QUEUE_TTL_SEC` | Di-pick, dibatalkan, kedaluwarsa, clear-queue |
| Pesan yang sedang tampil | 1 | Diganti pesan berikutnya |
| Riwayat untuk snapshot | `POST_HISTORY` item | Tergeser item baru, purge |
| Buffer replay SSE | `POST_SSE_REPLAY` event | Tergeser, purge |
| Counter rate limit | per session/IP | Kedaluwarsa otomatis |
| Statistik | angka saja | Restart |

Aturan log: hanya `id`, `origin`, panjang teks, `verdict`, `p_spam`, `source`, `latency_ms`. **Dilarang** menulis `text`, `name`, prompt, atau body request/response model ke log, termasuk di level `debug`/`trace`. Uji 13.2 memeriksa ini.

---

## 12. Kontrak dengan server model Tukang Pos

Server dijalankan repo model terpisah (`spam-model-server-requirements.md`):

```bash
llama-server -m spam-q8_0.gguf --alias spam-gemma3-270m \
  --host 127.0.0.1 --port 4012 --jinja -c 512 -np 1 -t 1 --temp 0
```

- Backend mengecek `GET http://127.0.0.1:4012/health` setiap 10 detik. Selama mati, semua item memakai cadangan (`llm_down`) tanpa menunggu deadline, dan `/health` backend melaporkan `post_llm: down`.
- **RAM bertiga:** Qwen Maze Q8_0 ±1,0–1,2 GB + LFM Kebun Q8_0 ±0,45–0,6 GB + Gemma Q8_0 ±0,35–0,45 GB. Totalnya bisa melewati 2 GB. Ukur dengan ketiga server aktif. Kalau lewat: Kebun pakai `farm-q4_k_m.gguf`, atau kecilkan `-c` server Maze.
- **CPU:** Tukang Pos memanggil model paling sering sekali per ±5–12 detik dan hanya saat ada penonton. Mulai dengan `-t 1`. Maze tetap prioritas latensi.

---

## 13. Pengujian

### 13.1 Golden test (wajib, memblokir rilis)

`fixtures/golden_post/golden_spam.json` dibuat oleh `export_golden_spam.py` dari `spam_data.py`:

| Bagian | Isi | Yang diuji di Rust |
|---|---|---|
| `system_prompt` | String system prompt | Sama dengan `spec.json` yang dipakai |
| `clean_cases` (42) | input → user content | `prompt.rs` byte-identik, termasuk emoji di batas 600 karakter, `\r\n`, tab, NBSP, `\n` berlebih |
| `parse_cases` (18) | teks jawaban → label, kategori | `parse.rs` |
| `logprob_cases` (7) | respons llama-server → `p_spam` | `parse.rs` (toleransi 1e-6) |
| `mock_cases` (41) | teks → label, kategori, p | `mock.rs` |

Kalau `spam_data.py` di HF berubah (model dilatih ulang), jalankan ulang `export_golden_spam.py` dan salin `spam_spec.json` baru.

### 13.2 Test lain

| Test | Harus |
|---|---|
| FIFO | 10 session mengirim berurutan → tampil persis urutan diterima, sebelum teks acak apa pun |
| Prioritas | Antrian kosong → teks acak; pesan masuk → pesan itu tampil paling lambat setelah 1 item berikutnya (efek prefetch) |
| Satu panggilan | 50 penonton SSE + 20 item → LLM palsu dipanggil tepat 20 kali, semua penonton menerima 20 event `item` identik |
| Prefetch | LLM palsu 1,5 dtk → tidak ada jeda antar item. LLM palsu 10 dtk → item tampil setelah deadline dengan `source=fallback, reason=timeout` |
| Jeda | 0 penonton selama 60 dtk → `paused`, 0 panggilan LLM. Penonton datang → `resumed` |
| Validasi | Setiap baris tabel 6.1 menghasilkan kode error yang benar; 281 karakter emoji ditolak, 280 diterima |
| Batas | cooldown, pending per session, batas IP, antrian penuh, TTL |
| Batal | `DELETE` milik sendiri → 204; milik orang lain → 404; sudah di-pick → 409 |
| Shuffle bag | 157 pick pertama = 157 id berbeda; tidak ada id sama berurutan di pergantian bag |
| Tanpa penyimpanan | Modul `post` dibangun tanpa handle Mongo (dicek saat kompilasi: konstruktor tidak menerimanya). Setelah 100 pesan, tidak ada file baru di disk |
| Log bersih | Tangkap output `tracing` di level `trace` selama 20 pesan unik → tidak ada satu pun teks pesan atau nama di log |
| Purge | Setelah purge, snapshot baru tanpa riwayat; event `purge` terkirim |

### 13.3 Definition of done

- Golden test v1, v2, v3 lulus, plus `cargo clippy -- -D warnings` dan `cargo fmt --check`.
- Frontend Tukang Pos berjalan penuh dengan `POST_LLM_MODE=mock`, lalu berganti ke `http` tanpa perubahan kode.
- Di VPS dengan server model aktif: 1 jam berjalan dengan penonton → `by_source.fallback` ≤ 1%, `random_accuracy` ≥ 90%, latensi model p95 < 1,5 detik.

---

## 14. Non-fungsional

| Aspek | Requirement |
|---|---|
| CPU backend | Di luar panggilan model, modul ini praktis nol (satu timer per item) |
| RAM backend | Tambahan < 10 MB (antrian 50 × 280 karakter + riwayat + buffer) |
| Beban | 200 penonton SSE + 20 kiriman/menit: event `item` sampai ke semua penonton < 500 ms |
| Shutdown | Tidak ada yang perlu disimpan. Tutup SSE dengan rapi |
| Observabilitas | Setiap menit: jumlah penonton, panjang antrian, item/menit, `source`, latensi model, `random_accuracy`. Tanpa teks |

---

## 15. Di luar cakupan

- Menyimpan pesan pengguna, riwayat, atau koreksi (termasuk tombol "Bukan, ini aman/spam" yang mengubah model).
- Akun pengguna, login, atau moderasi manusia selain endpoint admin.
- Mendeteksi kata kasar/toksik (model hanya mendeteksi spam). Blocklist 6.3 adalah satu-satunya filter isi.
- Lebih dari satu ban berjalan, atau ban per pengguna.
- Bahasa selain Inggris untuk teks acak (pengguna tetap boleh menulis Indonesia; model dilatih dua bahasa).

---

## Lampiran A — Membuat ulang file pendamping

```bash
python3 make_random.py          # → random_messages_en.json (157 pesan, validasi otomatis)
python3 export_golden_spam.py   # → golden_spam.json (butuh spam_data.py di folder yang sama atau PYTHONPATH)
```

Validasi di `make_random.py`: setiap teks ≤ 280 karakter, tidak berubah oleh `clean_text`, tidak ada duplikat, dan tidak sama dengan 28 pesan ujian game.
