# Tukang Pos — Requirement Repo Model (llama-server)

> Versi 1 · 19 Desember 2026
> Cakupan: **repo model terpisah** yang menjalankan model Tukang Pos sebagai API di `127.0.0.1:4012`, untuk dipakai backend Rust (`maze-rust-backend-requirements-v3-tukang-pos.md`) di VPS yang sama.
> Model: [`laskar-ks/spam-gemma3-270m`](https://huggingface.co/laskar-ks/spam-gemma3-270m), full fine-tune dari `google/gemma-3-270m-it`.
> Pola sama dengan repo model Maze (`:4010`) dan Kebun (`:4011`).

---

## 1. Tujuan

Repo ini **tidak berisi kode aplikasi**. Isinya hanya:

1. Skrip unduh GGUF + file pendamping dari Hugging Face (dengan `HF_TOKEN`), versi dikunci, checksum diverifikasi.
2. Skrip start `llama-server` dengan pengaturan yang sama dengan saat training.
3. Skrip uji `check_spam_server.py`: format prompt cocok dengan data latih, P(spam) terbaca dari logprobs, dan 28 pesan game dijawab benar.
4. Service systemd yang otomatis hidup lagi kalau mati.

```
maze-api (Rust, modul post)
        │  POST /v1/chat/completions  (logprobs: true)
        ▼
llama-server 127.0.0.1:4012   ← repo ini
        ▼
spam-q8_0.gguf (dari HF, diunduh sekali)
```

---

## 2. Lingkungan VPS

| Kebutuhan | Nilai | Catatan |
|---|---|---|
| OS / CPU | Sama dengan repo Maze (Linux x86_64, AVX2) | |
| RAM untuk model ini | ±0,35–0,45 GB | GGUF ±290 MB + konteks kecil. **Berbagi** 2 GB dengan Maze dan Kebun: ukur ketiganya bersamaan |
| Disk | 1 GB kosong | GGUF + cadangan saat update |
| Port | `4012` **hanya di 127.0.0.1** | |

---

## 3. Artefak model (repo HF)

| File | Ukuran (perkiraan) | Dipakai? |
|---|---|---|
| `spam-q8_0.gguf` | ±290 MB | **Default produksi** |
| `spam-f16.gguf` | ±540 MB | Cadangan kalau Q8_0 gagal uji bagian 9 |
| `spam_spec.json` | kecil | **Wajib.** System prompt, kategori, `threshold`. Disalin juga ke backend (`prompts/post/spec.json`) |
| `sample_prompt.txt` | kecil | **Wajib.** Untuk cek format prompt (bagian 8) |
| `spam_data.py` | kecil | **Wajib.** Dipakai skrip uji (format prompt, parser, 28 pesan game) |
| `NOTICE`, `README.md` | kecil | Lisensi Gemma (bagian 11) |
| `model.safetensors`, tokenizer | ±540 MB | Tidak dipakai server |

Aturan (sama dengan repo Maze):
- `MODEL_REVISION` = **commit SHA** repo HF, bukan `main`.
- SHA-256 setiap file LFS harus sama dengan `lfs.oid` di `/api/models/{repo}/tree/{revision}`.
- Server membaca file lokal di `MODEL_DIR`, tidak mengunduh saat start.

---

## 4. Konfigurasi (`.env`)

| Variabel | Default | Arti |
|---|---|---|
| `HF_TOKEN` | – | Token HF (read). Wajib, karena repo privat. Hanya dipakai skrip unduh |
| `MODEL_REPO` | `laskar-ks/spam-gemma3-270m` | |
| `MODEL_REVISION` | **commit SHA** | |
| `MODEL_FILE` | `spam-q8_0.gguf` | |
| `MODEL_DIR` | `/opt/spam-model/models` | |
| `LLAMA_BIN` | `/opt/maze-model/llama.cpp/build/bin/llama-server` | Boleh memakai build llama.cpp yang sama dengan repo Maze, asalkan versi itu lulus bagian 8–9 |
| `LLAMA_HOST` | `127.0.0.1` | **Jangan diganti ke 0.0.0.0** |
| `LLAMA_PORT` | `4012` | |
| `LLAMA_ALIAS` | `spam-gemma3-270m` | Sama dengan `POST_LLM_MODEL` di backend |
| `LLAMA_CTX` | `512` | Prompt terpanjang ±330 token (pesan dipotong 600 karakter) + jawaban 8 token |
| `LLAMA_PARALLEL` | `1` | Backend memanggil berurutan (satu ban berjalan) |
| `LLAMA_THREADS` | `1` | Naikkan ke 2 kalau latensi p95 > 1,5 dtk dan CPU masih longgar |
| `LLAMA_API_KEY` | kosong | Opsional. Kalau diisi, backend juga harus mengisi `POST_LLM_API_KEY` |
| `LLAMA_EXTRA_ARGS` | kosong | Misalnya `--metrics` |

`.env` izin `600`. `HF_TOKEN` dan `LLAMA_API_KEY` tidak boleh muncul di argumen command line atau di log.

---

## 5. llama.cpp

- Arsitektur Gemma 3 sudah lama didukung llama.cpp. Versi yang dikunci untuk Maze (Qwen3.5) sudah cukup baru, jadi build yang sama boleh dipakai bersama.
- Kalau ingin build terpisah, ikuti cara build di requirement repo Maze (`GGML_NATIVE=ON`, `LLAMA_CURL=OFF`, target `llama-server`).

---

## 6. Menjalankan server

### 6.1 Perintah

```bash
llama-server \
  -m "$MODEL_DIR/$MODEL_FILE" --alias "$LLAMA_ALIAS" \
  --host 127.0.0.1 --port 4012 \
  --jinja -c 512 -np 1 -t "$LLAMA_THREADS" \
  --temp 0
```

### 6.2 Arti flag

| Flag | Alasan |
|---|---|
| `--jinja` | Memakai chat template Gemma yang tertanam di GGUF, sama dengan saat training. Template ini menggabungkan pesan `system` ke awal pesan `user` |
| **tanpa** `--chat-template-kwargs` | Itu khusus Qwen (Maze). Gemma tidak punya mode thinking |
| `-c 512 -np 1` | Satu slot 512 token |
| `--temp 0` | Greedy, sama dengan evaluasi notebook. Backend tetap mengirim `temperature` di setiap request |
| `--metrics` *(opsional)* | Endpoint `/metrics` |

### 6.3 Skrip

Sama polanya dengan repo Maze, hanya nilai berbeda:

```
spam-model/
├─ .env.example
├─ scripts/
│  ├─ download_model.sh        # unduh MODEL_FILE + spam_spec.json + sample_prompt.txt + spam_data.py + NOTICE, verifikasi SHA-256
│  ├─ start.sh                 # baca .env, jalankan perintah 6.1 (exec)
│  └─ check_spam_server.py     # bagian 9 (file pendamping, hanya pustaka standar Python)
├─ systemd/spam-model.service
├─ NOTICE                      # salinan NOTICE dari repo HF
└─ README.md
```

`systemd/spam-model.service`: salin dari `maze-model.service`, ganti nama, `WorkingDirectory=/opt/spam-model`, `EnvironmentFile=/opt/spam-model/.env`, dan `MemoryMax=600M` supaya model ini tidak bisa menghabiskan RAM milik Maze.

---

## 7. Kontrak API untuk backend Rust

**Request** (dari backend, bagian 8.3 requirement v3):

```json
{
  "model": "spam-gemma3-270m",
  "messages": [
    {"role": "system", "content": "<spam_spec.system_prompt>"},
    {"role": "user", "content": "Message:\nYour parcel is on hold, pay the fee at parcel-fee.site"}
  ],
  "temperature": 0, "max_tokens": 8, "logprobs": true, "top_logprobs": 10, "stream": false
}
```

**Respons** yang dibutuhkan backend:

```json
{
  "choices": [{
    "message": {"role": "assistant", "content": "spam | phishing"},
    "logprobs": {"content": [
      {"token": "spam", "logprob": -0.027,
       "top_logprobs": [{"token": "spam", "logprob": -0.027}, {"token": "ham", "logprob": -3.62}, "..."]},
      "..."
    ]}
  }]
}
```

- P(spam) = `1 / (1 + exp(logprob_ham − logprob_spam))` dari `top_logprobs` token **pertama**. Contoh di atas: ±0,973.
- `GET /health` → `200` saat siap. Backend mengeceknya setiap 10 detik.

---

## 8. Cek format prompt (wajib)

Kalau template di GGUF berbeda sedikit saja dari template saat training (spasi, baris baru, cara menggabungkan system prompt), akurasi bisa turun tanpa error apa pun. `check_spam_server.py` langkah 1:

1. Kirim `POST /apply-template` dengan pesan contoh yang sama dengan notebook cell 11 (`"Paket Anda tertahan, bayar ongkir di bit.ly/xx"`).
2. Bandingkan dengan `sample_prompt.txt` sampai `<start_of_turn>model\n`, setelah membuang `<bos>` di depan (llama-server bisa menambahkannya saat tokenisasi, bukan di teks).
3. Harus **sama persis**. Kalau beda, skrip menampilkan potongan di sekitar karakter pertama yang berbeda.

---

## 9. Kriteria diterima

Jalankan setelah server aktif:

```bash
MODEL_DIR=/opt/spam-model/models python3 scripts/check_spam_server.py
```

| Cek | Lulus kalau |
|---|---|
| Format prompt | Sama persis (bagian 8) |
| Logprobs | Setiap respons punya `top_logprobs` token pertama berisi `spam` atau `ham` |
| P(spam) tidak rusak | Tidak semua 28 nilai persis 0 atau 1. Kalau semuanya 0/1: ulangi dengan `CHECK_TEMPERATURE=-1`. Kalau itu lulus, set `POST_LLM_TEMPERATURE=-1` di backend |
| Akurasi game | ≥ 90% dari 28 pesan (`MIN_GAME_ACC`), dan cap per pesan sama dengan output notebook cell 17 |
| P(spam) vs notebook | Selisih per pesan dengan cell 17 ≤ 3 poin persen (kuantisasi Q8_0). Lebih dari itu → coba `spam-f16.gguf` |
| Latensi | p95 < 1,5 detik (`MAX_P95_MS`) dengan server Maze dan Kebun menganggur |
| RAM | Ketiga server aktif dan masing-masing sudah menjawab satu request: total RSS ketiganya ≤ 2 GB |

Contoh output:

```
[OK]   format prompt sama dengan sample_prompt.txt

Pesan game (ambang 0.46):
  ✓   99% SPAM penipuan        | Selamat! Anda menang hadiah 50 juta. Klik link ini sekarang
  ✓    1% HAM  aman            | Bu, nanti sore ada rapat warga jam 4 ya.
  ...
akurasi game 28/28 = 100.0% (minimal 90%)
[OK]   P(spam) berisi angka di antara 0 dan 1
latensi: median 310 ms, p95 520 ms (maks 1500)

LULUS
```

---

## 10. Operasional

- **Update model** (setelah training ulang): ganti `MODEL_REVISION` → `download_model.sh` → restart service → `check_spam_server.py` → salin `spam_spec.json` baru ke backend (ambang bisa berubah) → jalankan ulang `export_golden_spam.py` di backend.
- **Log:** llama-server tidak boleh dijalankan dengan flag yang mencetak isi prompt (misalnya `--verbose` / `--log-verbose`), karena prompt berisi pesan pengguna. Backend sudah berjanji tidak menyimpan pesan.
- **Keamanan:** port hanya `127.0.0.1`; firewall menolak 4012 dari luar.

---

## 11. Lisensi Gemma

Model ini turunan Gemma, jadi terikat **Gemma Terms of Use** (ai.google.dev/gemma/terms) dan **Gemma Prohibited Use Policy**. Hal praktis untuk proyek ini (bukan nasihat hukum):

- Simpan file `NOTICE` di repo ini dan di repo HF. Jangan dihapus saat update.
- Menjalankan model untuk game di website termasuk menyediakan layanan (hosted service). Di halaman syarat penggunaan situs, cantumkan bahwa pengguna tidak boleh memakai layanan untuk hal yang dilarang Gemma Prohibited Use Policy, dengan link ke kebijakan itu.
- Kalau repo HF nanti dibuat publik, README dan NOTICE yang dibuat notebook sudah memenuhi kewajiban pemberitahuan.

---

## 12. Di luar cakupan

- Endpoint klasifikasi publik langsung ke llama-server (semua lewat backend).
- Batching banyak pesan sekaligus.
- Model kedua untuk mendeteksi kata kasar/toksik.
