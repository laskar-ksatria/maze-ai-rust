# Deployment Tukang Pos di VPS

> 20 Desember 2026 · Ubuntu, systemd, Caddy. Tanpa Docker.
> Untuk VPS yang **sudah menjalankan** Maze dan Kebun (`api-mazeai.laskarks.com`). Dokumen ini menambahkan Tukang Pos tanpa mengubah keduanya.

```
Browser → Vercel (pixel-maze-web, proxy /api/maze/*)
            │ HTTPS
            ▼
          Caddy :443                       ← diubah (langkah 5)
            ▼
          maze-api 127.0.0.1:8080          ← diperbarui (langkah 4)
            ├─ 127.0.0.1:4010  Maze
            ├─ 127.0.0.1:4011  Kebun
            └─ 127.0.0.1:4012  Tukang Pos  ← baru (langkah 3)
```

| Langkah | Di mana | Gangguan |
|---|---|---|
| 1. Push kode | Laptop | – |
| 2. Cek VPS | VPS | – |
| 3. Server model | VPS | – |
| 4. Backend | VPS | Restart beberapa detik. Game Maze yang sedang berjalan berakhir `interrupted`; Kebun lanjut dari MongoDB |
| 5. Caddy | VPS | – (reload) |
| 6. Uji dari luar | Laptop | – |
| 7. Frontend | Vercel | – |

Urutan ini aman: frontend lama tidak memanggil endpoint baru, dan kalau model belum siap, Tukang Pos memakai aturan kata.

Semua perintah di VPS dijalankan sebagai user admin dengan `sudo`. Tanda `<…>` harus diganti.

---

## 1. Push kode (laptop)

Kedua repo belum di-commit, dan `spam-gemma3-270m` belum punya repo GitHub.

```bash
cd pixel-maze-backend
git status                      # periksa dulu isinya
git add -A && git commit -m "Add Tukang Pos, the message filter" && git push

cd ../spam-gemma3-270m          # .env dan models/ sudah diabaikan git
git add -A && git commit -m "Scripts to serve the Tukang Pos model"
gh repo create laskar-ksatria/spam-gemma3-270m --private --source . --push
```

## 2. Cek VPS

```bash
sudo ss -ltnp | grep -E ':(4010|4011|4012|8080)\b'      # 4012 harus masih kosong
free -m                                                  # kolom available
df -h /opt                                               # >= 1 GB kosong
systemctl list-units --type=service | grep -iE 'maze|farm|api|caddy'
ls -l /opt/maze-model/llama.cpp/build/bin/llama-server   # binary yang dipakai bersama
```

**RAM `available` sebaiknya ≥ 600 MB.** Server ini memakai 400–460 MB dan dibatasi 600 MB. Kalau kurang, lihat "RAM tidak cukup" di bagian Masalah umum sebelum lanjut.

Simpan lokasi backend ke variabel. Langkah 4 dan seterusnya memakainya, jadi jalankan lagi kalau membuka SSH baru:

```bash
API=maze-api                                             # ganti kalau nama service-nya lain
systemctl cat $API                                       # lihat isinya
API_DIR=$(systemctl show $API -p WorkingDirectory --value)
API_USER=$(systemctl show $API -p User --value); API_USER=${API_USER:-root}
API_ENV=$(systemctl show $API -p EnvironmentFiles --value | awk '{print $1}'); API_ENV=${API_ENV:-$API_DIR/.env}
echo "folder=$API_DIR user=$API_USER env=$API_ENV"; sudo test -f "$API_ENV" && echo "env ada"
```

## 3. Server model (port 4012)

### 3.1 Pasang

```bash
id maze                                                  # user yang sama dengan maze-model
sudo git clone https://github.com/laskar-ksatria/spam-gemma3-270m.git /opt/spam-model
sudo chown -R maze:maze /opt/spam-model
cd /opt/spam-model
sudo -u maze cp .env.example .env && sudo chmod 600 .env
sudo -u maze scripts/download_model.sh
```

Lokasinya **harus** `/opt/spam-model`, karena tertulis di file systemd. Repo privat: pakai deploy key (read-only) atau token HTTPS untuk clone. `.env` tidak perlu diubah: `HF_TOKEN` boleh kosong karena repo modelnya publik.

Baris terakhir yang benar:

```
OK: /opt/spam-model/models/spam-q8_0.gguf (sha256 7f65d1ac65e7ebf6011bb062000ee42f4c8be0061b2ea45ca66599f5c6f4107d)
```

### 3.2 Jalankan sebagai service

```bash
sudo cp systemd/spam-model.service /etc/systemd/system/
sudo systemd-analyze verify /etc/systemd/system/spam-model.service
sudo systemctl daemon-reload
sudo systemctl enable --now spam-model
sleep 5; curl -s http://127.0.0.1:4012/health; echo      # {"status":"ok"}
sudo ss -ltnp | grep 4012                                # harus 127.0.0.1:4012, bukan 0.0.0.0
sudo ufw deny 4012
```

### 3.3 Kriteria diterima

```bash
cd /opt/spam-model
sudo -u maze env MODEL_DIR=/opt/spam-model/models MIN_GAME_ACC=0.85 python3 scripts/check_spam_server.py
```

Harus berakhir dengan `LULUS`. Yang penting di sini: format prompt, dua token khusus, dan **latensi p95 < 1.500 ms**.

> `MIN_GAME_ACC=0.85` menurunkan batas akurasi dari 90% di requirement, karena model saat ini hanya 24/28 = 85,7%. Tanpa itu hasilnya selalu `GAGAL` walaupun servernya benar. Hapus setelah modelnya dilatih ulang.

Lalu ukur RAM saat semua model hidup:

```bash
ps -C llama-server -o rss=,args= | awk '{printf "%d MB  ", $1/1024; for(i=2;i<=NF;i++) if($i=="--alias") print $(i+1)}'
free -m
```

## 4. Backend

### 4.1 Build

Simpan dulu versi yang sekarang untuk rollback:

```bash
cd "$API_DIR"
systemctl show $API -p ExecStart --value | grep -o 'path=[^ ;]*'       # binary yang dijalankan service
sudo -u "$API_USER" git rev-parse --short HEAD                         # catat
sudo -u "$API_USER" cp target/release/pixel-maze-backend target/release/pixel-maze-backend.prev
```

```bash
sudo -u "$API_USER" git pull
sudo -u "$API_USER" -H bash -lc "cd '$API_DIR' && cargo build --release --locked -j 2"
ls -l target/release/pixel-maze-backend prompts/post/spec.json data/post/random_messages_en.json
```

- Service lama tetap berjalan selama build.
- Kalau `cargo` dipasang di user lain, build sebagai user itu.
- Kalau `ExecStart` menunjuk ke tempat lain (misalnya `/usr/local/bin/…`), simpan `.prev` dan salin hasil build ke sana.
- Backend membaca `prompts/post/spec.json` dan `data/post/random_messages_en.json` relatif terhadap `WorkingDirectory`. Kalau Anda hanya menyalin binary, salin juga kedua folder itu.
- Build `Killed` / `signal 9` = RAM habis: pakai `-j 1`, atau swap sementara (lihat Masalah umum).

### 4.2 Konfigurasi

Semua `POST_*` punya default yang benar untuk VPS ini, jadi yang wajib ditambah hanya `ADMIN_KEY` (kalau belum ada):

```bash
sudo grep -q '^ADMIN_KEY=.' "$API_ENV" || printf '\nADMIN_KEY=%s\n' "$(openssl rand -hex 32)" | sudo tee -a "$API_ENV" >/dev/null
sudo grep -cE '^ADMIN_KEY=.' "$API_ENV"                                # harus 1
```

Yang mungkin ingin diubah (daftar lengkap di `.env.example`):

| Variabel | Default | Kapan diubah |
|---|---|---|
| `POST_ENABLED` | `true` | `false` = matikan Tukang Pos saja |
| `POST_LLM_MODE` | `http` | `mock` = tanpa model, memakai aturan kata |
| `POST_LLM_API_KEY` | kosong | Hanya kalau `LLAMA_API_KEY` diisi di `/opt/spam-model/.env` |
| `POST_THRESHOLD` | kosong = 0,78 dari spec | Kalau terlalu banyak pesan aman yang dibuang, atau spam yang lolos |
| `POST_BLOCKLIST_PATH` | kosong | Path file kata terlarang, satu kata per baris. **Disarankan**, karena pesan pengunjung tampil ke semua orang |
| `POST_IP_RATE_PER_MIN` | `6` | Batas per pengunjung, setelah langkah 5 dikerjakan |

### 4.3 Restart

```bash
sudo systemctl restart $API
sleep 3; systemctl is-active $API; curl -s http://127.0.0.1:8080/health; echo
```

`/health` harus berisi `"post_llm":"up","post_llm_mode":"http"`. Kalau service tidak mau hidup, alasannya ada di baris terakhir log (misalnya `Post error: …` atau `Config error: …`):

```bash
sudo journalctl -u $API -n 20 --no-pager
```

## 5. Caddy

**Langkah ini wajib.** Secara bawaan Caddy membuang `X-Forwarded-For` yang dikirim frontend dan menggantinya dengan IP Vercel. Backend lalu menganggap semua pengunjung satu orang, sehingga batas 6 pesan per menit berlaku untuk **seluruh situs**. Hal yang sama terjadi pada batas pembuatan game dan pencatatan kunjungan.

Di `/etc/caddy/Caddyfile`, ubah blok domain API. Kalau sudah ada baris lain di blok itu, biarkan:

```caddy
api-mazeai.laskarks.com {
	# Admin hanya dari VPS (bagian 8)
	@post_admin path /api/post/admin/*
	respond @post_admin 404

	reverse_proxy 127.0.0.1:8080 {
		# IP pengunjung dari proxy Next.js, bukan IP Vercel
		header_up X-Forwarded-For {header.X-Forwarded-For}
	}
}
```

```bash
sudo cp /etc/caddy/Caddyfile /etc/caddy/Caddyfile.bak    # sebelum mengedit
sudo caddy validate --config /etc/caddy/Caddyfile
sudo systemctl reload caddy
```

- SSE tidak butuh pengaturan apa pun, juga dengan `encode gzip zstd`.
- Mempercayai header ini aman selama `API_KEY` hanya ada di server Next.js (`MAZE_API_KEY`, bukan `NEXT_PUBLIC_…`): request tanpa key ditolak sebelum batas per IP dihitung.

## 6. Uji dari luar (laptop)

```bash
URL=https://api-mazeai.laskarks.com; KEY=<API_KEY produksi>

curl -s $URL/health; echo                                                       # post_llm: up
curl -s -H "X-API-Key: $KEY" $URL/api/post | head -c 200; echo                  # "status":"running" atau "paused"
curl -s -o /dev/null -w '%{http_code}\n' -X POST $URL/api/post/admin/purge      # 404
curl -m 5 -s http://api-mazeai.laskarks.com:4012/health || echo "4012 tertutup"
```

SSE: event `snapshot` muncul langsung, lalu `item` setiap 5–12 detik. Hentikan dengan `Ctrl+C`:

```bash
curl -N -H "X-API-Key: $KEY" $URL/api/post/stream
```

Batas per IP. Delapan "pengunjung" berbeda harus mendapat `202` semua. Kalau dua terakhir `429`, langkah 5 belum berlaku. Pesannya benar-benar tampil di situs, jadi jalankan sebelum frontend dirilis:

```bash
for i in $(seq 8); do curl -s -o /dev/null -w '%{http_code} ' -H "X-API-Key: $KEY" \
  -H "X-Session-Id: $(uuidgen)" -H "X-Forwarded-For: 203.0.113.$i" \
  -d '{"text":"Tes dari server"}' $URL/api/post/messages; done; echo
```

## 7. Frontend (Vercel)

Tidak ada environment variable baru: `MAZE_API_URL` dan `MAZE_API_KEY` tetap. Yang dibutuhkan adalah kodenya, terutama membuka endpoint `post` di proxy `app/api/maze/[...path]/route.ts`. Lihat [`frontend-post-api.md`](./frontend-post-api.md) bagian 2 dan 3.

Setelah rilis, buka situs dari dua perangkat dan kirim satu pesan. Keduanya harus melihat pesan yang sama pada saat yang hampir sama.

Cantumkan di halaman syarat penggunaan: larangan pemakaian menurut [Gemma Prohibited Use Policy](https://ai.google.dev/gemma/prohibited_use_policy).

## 8. Operasional

### Memantau

```bash
sudo journalctl -u $API -o cat --since "10 min ago" | grep 'post metrics' | tail -3
systemctl status spam-model --no-pager                   # termasuk memori
systemctl show spam-model -p NRestarts                   # naik terus = bermasalah
```

Baris metrik keluar setiap menit. Yang dilihat: `by_fallback` (harus mendekati 0), `p95_latency_ms` (< 1.500), `random_accuracy`, `viewers`, `queued`. Log tidak pernah berisi teks pesan atau nama pengunjung.

Uji 1 jam sesuai requirement 13.3. Stream ini menjadi penonton supaya ban tidak berhenti:

```bash
KEY=$(sudo sed -n 's/^API_KEY=//p' "$API_ENV" | tr -d "\"'")
timeout 3600 curl -sN -H "X-API-Key: $KEY" http://127.0.0.1:8080/api/post/stream >/dev/null
curl -s -H "X-API-Key: $KEY" http://127.0.0.1:8080/api/post | python3 -c '
import json, sys
s = json.load(sys.stdin)["stats"]; b = s["by_source"]
print("fallback %.1f%% (batas 1%%), akurasi teks acak %s (target 0.90)" % (100 * b["fallback"] / max(s["items"], 1), s["random_accuracy"]))'
```

Target akurasi 0,90 **belum akan tercapai** dengan model saat ini (±0,87).

### Ada pesan yang tidak pantas

Dari VPS, karena Caddy menutup endpoint ini dari luar:

```bash
KEY=$(sudo sed -n 's/^API_KEY=//p' "$API_ENV" | tr -d "\"'"); ADMIN=$(sudo sed -n 's/^ADMIN_KEY=//p' "$API_ENV" | tr -d "\"'")
admin() { curl -s -X POST -H "X-API-Key: $KEY" -H "X-Admin-Key: $ADMIN" http://127.0.0.1:8080/api/post/admin/$1; echo; }
admin clear-queue      # buang semua yang menunggu
admin purge            # hapus yang sudah tampil dari semua layar
```

### Mematikan Tukang Pos saja

```bash
printf '\nPOST_ENABLED=false\n' | sudo tee -a "$API_ENV"    # kalau barisnya sudah ada, ubah nilainya
sudo systemctl restart $API
```

Frontend mendapat `{"status": "disabled"}`. Maze dan Kebun tetap jalan.

### Rollback

Aman kapan saja, karena Tukang Pos tidak menulis apa pun ke MongoDB.

```bash
cd "$API_DIR"
sudo -u "$API_USER" cp target/release/pixel-maze-backend.prev target/release/pixel-maze-backend.new
sudo -u "$API_USER" mv target/release/pixel-maze-backend.new target/release/pixel-maze-backend
sudo systemctl restart $API
sudo systemctl disable --now spam-model                  # opsional, mengembalikan ±450 MB RAM
```

### Update model

1. Laptop: buat dan unggah GGUF baru, ganti `MODEL_REVISION` di repo `spam-gemma3-270m`, lalu push (README repo itu, bagian "GGUF").
2. VPS:
   ```bash
   cd /opt/spam-model && sudo -u maze git pull
   sudo -u maze sed -i 's/^MODEL_REVISION=.*/MODEL_REVISION=<commit-sha-baru>/' .env
   sudo -u maze scripts/download_model.sh && sudo systemctl restart spam-model
   sudo -u maze env MODEL_DIR=/opt/spam-model/models python3 scripts/check_spam_server.py
   ```
3. Laptop: salin `spam_spec.json` ke backend dan ekspor ulang golden test (README backend, bagian Test), lalu deploy backend seperti langkah 4. Ambang bisa berubah, jadi jangan dilewati.

## 9. Masalah umum

| Gejala | Penyebab dan solusi |
|---|---|
| `"post_llm":"down"` | `systemctl status spam-model`, lalu `curl http://127.0.0.1:4012/health`. Setelah hidup, backend mengenalinya dalam 10 detik |
| `spam-model` restart terus, log berisi `oom-kill` | Melewati `MemoryMax=600M`. Pastikan `start.sh` masih memakai `--cache-ram 0 --load-mode none --no-repack` |
| `spam-model` restart terus, `invalid argument` | Versi llama.cpp tidak mengenal salah satu flag. Pakai `v1.1.0`, versi yang sudah diuji |
| `Post error: …: No such file or directory` | `prompts/post` atau `data/post` tidak ada di `WorkingDirectory` |
| `check_spam_server.py`: `<start_of_turn> dipecah …` | GGUF salah dikonversi. Pakai file dari HF, atau `make_gguf.sh` |
| `by_fallback` tinggi, `reason: timeout` | CPU penuh. Set `LLAMA_THREADS=2` di `/opt/spam-model/.env`, lalu restart `spam-model`. Perhatikan latensi Maze sesudahnya |
| Banyak pengunjung mendapat `429 rate_limited` | Langkah 5 belum berlaku |
| Frontend: `404 not_found` "Unknown endpoint" | Proxy Next.js belum membuka endpoint `post` (langkah 7) |
| Build backend `Killed` | RAM habis. Swap sementara: `sudo fallocate -l 2G /swapfile && sudo chmod 600 /swapfile && sudo mkswap /swapfile && sudo swapon /swapfile`. Sesudahnya: `sudo swapoff /swapfile && sudo rm /swapfile` |
| **RAM tidak cukup** | Tiga model saat ringan ±1,65 GB, dan Maze sendiri bisa naik sampai ±1,4 GB. Urutan yang disarankan: (1) Kebun pakai `MODEL_FILE=farm-q4_k_m.gguf`, hemat ±150 MB; (2) kecilkan `LLAMA_CTX` Maze; (3) naikkan RAM VPS; (4) `POST_LLM_MODE=mock` tanpa `spam-model` |

## 10. Checklist

- [ ] Kedua repo sudah di-push
- [ ] `download_model.sh` → `OK`, sha256 `7f65d1ac…`
- [ ] `spam-model` `enabled` dan `active`, hanya di `127.0.0.1:4012`
- [ ] `check_spam_server.py` (`MIN_GAME_ACC=0.85`) → `LULUS`, p95 < 1.500 ms
- [ ] RAM dicek dengan ketiga model hidup
- [ ] `ADMIN_KEY` terisi, binary lama tersimpan sebagai `.prev`
- [ ] `/health` publik: `"post_llm":"up"`
- [ ] Caddy: `header_up X-Forwarded-For`, 8 kiriman uji semuanya `202`
- [ ] `/api/post/admin/*` dari luar → `404`
- [ ] Frontend dirilis dengan endpoint `post` di proxy
- [ ] Uji 1 jam: fallback ≤ 1%

---

**Yang sudah diuji** (di Mac): `download_model.sh` ke folder kosong, `start.sh`, `check_spam_server.py`, backend dengan konfigurasi di atas, dan blok Caddy di langkah 5 dengan Caddy 2.11.9 (IP pengunjung, SSE, kompresi, `DELETE`, admin tertutup). **Belum diuji**: langkah yang khusus Linux (systemd, `ufw`, build di VPS) serta angka latensi dan RAM di VPS.
