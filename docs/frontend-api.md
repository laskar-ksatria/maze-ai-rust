# Maze AI — Panduan API untuk Frontend

> Versi 1 · 1 Desember 2026
> Untuk: `maze-ai-web` (Next.js di Vercel). Backend: Rust (`pixel-maze-backend`).
> Spesifikasi lengkap backend ada di [`requirement.md`](./requirement.md). Dokumen ini hanya berisi yang perlu diketahui frontend.
> Modul Kebun punya panduan sendiri: [`frontend-farm-api.md`](./frontend-farm-api.md).

---

## 1. Ringkasan alur

```
1. Buka halaman        → POST /api/visits                    (hitung pengunjung, sekali per kunjungan)
2. Tombol "Generate"   → POST /api/games                     → snapshot (status "ready")
3. Buka stream         → new EventSource(/api/games/{id}/stream?api_key=…)
4. Tombol "Start"      → POST /api/games/{id}/start          → event mengalir: thinking, thought, step, move, …
5. Animasi             → frontend memutar antrean step/bump dengan kecepatan tetap
6. Event "end"         → tampilkan layar hasil, lalu es.close()
```

Buka stream **sebelum** memanggil `start`, supaya tidak ada event yang terlewat.

---

## 2. Koneksi

| | |
|---|---|
| Base URL | `https://<domain-api>` (contoh env: `NEXT_PUBLIC_MAZE_API_URL`) |
| Prefix | Semua endpoint game dan visit ada di bawah `/api` |
| Format | JSON UTF-8 |
| CORS | Hanya origin di `CORS_ORIGINS` (default `https://maze-ai-web-dun.vercel.app`). Untuk development lokal sudah terdaftar `http://localhost:3111` |
| Body | Maksimal 4 KB (64 KB untuk pesan Tukang Pos) |

### 2.1 API key (wajib di semua `/api/*`)

Kirim salah satu:

| Cara | Contoh | Dipakai untuk |
|---|---|---|
| Header `X-API-Key` | `X-API-Key: <key>` | REST (disarankan) |
| Header `Authorization` | `Authorization: Bearer <key>` | REST (alternatif) |
| Query `api_key` | `/api/games/{id}/stream?api_key=<key>` | **SSE**, karena `EventSource` tidak bisa mengirim header |

Tanpa key atau key salah → `401 unauthorized`. `/health` tidak butuh key.

> Catatan keamanan: key yang ditaruh di `NEXT_PUBLIC_*` ikut terkirim ke browser, jadi siapa pun bisa melihatnya. Key ini hanya penghalang dari pemakaian sembarangan, bukan rahasia. Kalau perlu benar-benar rahasia, panggil REST lewat Route Handler Next.js (server-side). SSE tetap perlu langsung ke backend, karena fungsi Vercel punya batas durasi.

### 2.2 Session (`X-Session-Id`)

- Buat UUID v4 **sekali**, simpan di `localStorage`, kirim di header `X-Session-Id` pada request REST.
- Dipakai untuk: batas game aktif, hak `start`/`stop`, riwayat game, dan identitas pengunjung.
- Bukan UUID valid → `400 invalid_session`.
- SSE tidak butuh session: siapa pun yang punya `game_id` boleh menonton.

```ts
export function getSessionId(): string {
  let id = localStorage.getItem("maze_session_id");
  if (!id) {
    id = crypto.randomUUID();
    localStorage.setItem("maze_session_id", id);
  }
  return id;
}
```

### 2.3 Helper fetch

```ts
const API = process.env.NEXT_PUBLIC_MAZE_API_URL!;
const KEY = process.env.NEXT_PUBLIC_MAZE_API_KEY!;

export class ApiError extends Error {
  constructor(public status: number, public code: string, message: string) {
    super(message);
  }
}

export async function api<T>(path: string, init: RequestInit = {}): Promise<T> {
  const res = await fetch(`${API}${path}`, {
    ...init,
    headers: {
      "X-API-Key": KEY,
      "X-Session-Id": getSessionId(),
      ...(init.body ? { "Content-Type": "application/json" } : {}),
      ...init.headers,
    },
  });
  const body = await res.json().catch(() => null);
  if (!res.ok) {
    throw new ApiError(res.status, body?.error?.code ?? "http_error", body?.error?.message ?? res.statusText);
  }
  return body as T;
}
```

---

## 3. Endpoint

| Method | Path | Session | Fungsi | Respons sukses |
|---|---|---|---|---|
| `GET` | `/health` | – | Status backend (tanpa API key) | `200` / `503` |
| `POST` | `/api/games` | wajib | Buat map baru | `201` + snapshot |
| `POST` | `/api/games/{id}/start` | wajib (pemilik) | Mulai game | `202 {"status":"queued"}` |
| `POST` | `/api/games/{id}/start-step` | wajib (pemilik) | Mulai game, model memilih **setiap sel** (uji coba, 3.5) | `202 {"status":"queued","walk":"cell"}` |
| `POST` | `/api/games/{id}/stop` | wajib (pemilik) | Hentikan game | `202 {"status":"stopping"}` |
| `GET` | `/api/games/{id}` | – | Snapshot terbaru | `200` + snapshot |
| `GET` | `/api/games/{id}/stream` | – | Event live (SSE) | `text/event-stream` |
| `GET` | `/api/games?limit=20` | wajib | Riwayat game session ini | `200 {"games":[…]}` |
| `POST` | `/api/visits` | wajib | Catat satu kunjungan | `201` |
| `GET` | `/api/visits/stats?days=30` | – | Statistik pengunjung | `200` |

### 3.1 `POST /api/games`

Body opsional: `{"level": "forest", "difficulty": "hard"}`. Produksi hanya `forest`; level lain → `400 invalid_level`.

| `difficulty` | Map | Forest (rata-rata) |
|---|---|---|
| `normal` | Lorong panjang, sedikit cabang (sama seperti data training) | 7 persimpangan, 8 jalan buntu, rute 45–90 sel |
| `hard` | Banyak persimpangan dan jalan buntu; exit di antara jalan buntu terjauh | 14 persimpangan, 17 jalan buntu, rute 36–80 sel, ≥ 6 persimpangan di rute |

Tanpa `difficulty` → nilai `MAZE_DIFFICULTY` di server (default `normal`). Nilai lain → `400 invalid_difficulty`. Map `hard` butuh lebih banyak panggilan model (uji dengan model asli: 21–70 panggilan, semua sampai exit), jadi game lebih lama.

- Memanggil lagi saat masih ada game `ready` (belum di-start) milik session yang sama → game lama otomatis `expired` dan diganti map baru. Jadi tombol "Generate" boleh ditekan berkali-kali.
- Saat game session ini masih `queued`/`running` → `429 too_many_active_games`.
- Maksimal 10 kali per menit per IP → `429 rate_limited`.
- Model AI mati → `503 llm_unavailable`.

### 3.2 Snapshot

Dikembalikan oleh `POST /api/games`, `GET /api/games/{id}`, dan event SSE `snapshot`.

```json
{
  "game_id": "78c180c0-6e8d-4416-af5c-f02acc940e52",
  "status": "ready",
  "level": "forest",
  "difficulty": "normal",
  "width": 21, "height": 15,
  "start": {"x": 19, "y": 13},
  "exit": {"x": 7, "y": 7},
  "shortest_path": 82,
  "junctions": 7,
  "dead_ends": 9,
  "grid":   [[1,1,1,…], …],
  "memory": [[-1,-1,…], …],
  "pos": {"x": 19, "y": 13},
  "stats": {"steps": 0, "wall_hits": 0, "mapped_pct": 1, "game_ms": 0, "model_calls": 0, "rounds": 0},
  "reason": null,
  "created_at": "2026-12-01T14:15:30Z",
  "seq": 0
}
```

| Field | Arti |
|---|---|
| `grid[y][x]` | Map asli: `0` jalan, `1` dinding. Untuk panel "Real world" |
| `memory[y][x]` | Catatan robot: `-1` belum diketahui (kabut), `0` jalan, `1` dinding. Untuk panel "Robot's view" |
| `pos` | Posisi robot sekarang |
| `exit` | Posisi exit (robot sendiri belum tahu sampai ia di sebelahnya) |
| `difficulty` | `normal` · `hard` |
| `walk` | `corridor` (dari `/start`, juga nilai sebelum di-start) · `cell` (dari `/start-step`) |
| `junctions` / `dead_ends` | Jumlah persimpangan (sel dengan ≥ 3 jalan) dan jalan buntu di map. Bisa ditampilkan sebagai info tingkat kesulitan |
| `status` | `ready` · `queued` · `running` · `ended` · `expired` |
| `reason` | `null` selama main. Setelah selesai: `exit` · `stopped` · `limit` · `error` · `expired` · `interrupted` |
| `seq` | Nomor event terakhir yang sudah tercermin di snapshot ini (lihat 4.3) |
| `stats.game_ms` | Total durasi animasi (300 ms per sel, 380 ms per tabrakan) |
| `stats.mapped_pct` | Persen jalan di map yang sudah dikenal robot |

### 3.3 `POST /api/games/{id}/start` dan `/stop`

- Hanya pemilik session → selain itu `403 not_owner`.
- `start` hanya untuk status `ready`; kalau tidak → `409 invalid_state`.
- `stop` untuk `ready`/`queued`/`running`. Game berakhir dengan `reason: "stopped"` (event `end` dikirim lewat stream). Game yang sudah selesai → `409 invalid_state`.

### 3.4 `GET /api/games?limit=20`

`limit` 1–100 (default 20). Urutan terbaru dulu.

```json
{
  "games": [
    {
      "game_id": "78c180c0-…",
      "status": "ended",
      "reason": "exit",
      "level": "forest",
      "difficulty": "normal",
      "shortest_path": 82,
      "junctions": 7,
      "stats": {"steps": 98, "wall_hits": 0, "mapped_pct": 67, "game_ms": 29400, "model_calls": 11, "rounds": 1},
      "created_at": "2026-12-01T14:15:30Z",
      "started_at": "2026-12-01T14:15:30Z",
      "ended_at": "2026-12-01T14:15:30Z"
    }
  ]
}
```

### 3.5 `POST /api/games/{id}/start-step` (uji coba)

Sama seperti `start` (pemilik saja, hanya status `ready`), tapi **satu panggilan model = satu sel**. Di `start` biasa, satu panggilan berjalan menyusuri lorong sampai persimpangan, jadi satu `move` bisa berisi banyak `step` sekaligus. Di sini model memutuskan up/down/left/right di setiap sel, sehingga di jalan lurus pun event mengalir per sel:

```
thinking → thought → step → move (cells: 1) → thinking → thought → step → move …
```

- Stream, event, dan snapshot sama persis dengan 4.1. Bedanya: `start` berisi `{"round": 1, "walk": "cell"}`, `move.cells` selalu `0` atau `1`, dan snapshot berisi `"walk": "cell"`.
- Pesan ke model tetap memakai format training (`Followed the corridor 1 cell(s) to …`), tapi model **tidak dilatih** untuk berjalan per sel. Pantau hasilnya sebelum dipakai di production.
- Panggilan model jauh lebih banyak (kira-kira satu per sel, 100–280 di map forest), jadi game lebih lama. Batas `limit` di mode ini 600 panggilan (bukan 200).
- Satu game hanya bisa dimulai sekali, lewat `start` atau `start-step`.

---

## 4. Stream SSE

```ts
const es = new EventSource(`${API}/api/games/${gameId}/stream?api_key=${encodeURIComponent(KEY)}`);
```

Setiap event punya `id` (nomor urut per game, mulai 1) dan `data` JSON satu baris. Pakai `addEventListener(<nama event>)`, bukan `onmessage`.

### 4.1 Daftar event

| Event | Data | Untuk frontend |
|---|---|---|
| `snapshot` | Snapshot lengkap (3.2). **Tanpa `id`** | Selalu event pertama di setiap koneksi |
| `queued` | `{"position": 1}` | "Menunggu giliran…" (model sedang dipakai game lain) |
| `start` | `{"round": 1}` | Game mulai |
| `round` | `{"round": 2, "reason": "steps"}` | Ronde baru. `reason`: `steps` (16 giliran habis), `no_tool_call` (model tidak memilih arah), `guard` (2× ditolak/tabrakan berturut-turut) |
| `thinking` | `{"call": 7}` | Indikator robot sedang berpikir |
| `thought` | `{"call": 7, "text": "Trying the new path down."}` | Gelembung pikiran / log. Bisa tidak ada kalau model tidak menulis kalimat |
| `step` | `{"x": 3, "y": 11, "t_ms": 1800, "revealed": [[2,11,1],[4,11,0]]}` | Gerakkan robot satu sel, buka kabut |
| `bump` | `{"x": 7, "y": 9, "dir": "up", "t_ms": 2180}` | Animasi menabrak dinding (posisi tidak berubah) |
| `move` | `{"call": 7, "dir": "down", "result": "moved", "cells": 6, "pos": {"x": 5, "y": 5}, "guided": true, "overridden": false}` | Ringkasan satu keputusan, untuk log |
| `refused` | `{"call": 8, "dir": "left", "reason": "that way is explored, nothing left there"}` | Log: gerakan sia-sia ditolak backend (robot tidak bergerak) |
| `error` | `{"code": "llm_timeout", "message": "…"}` | Tidak dikirim lagi. Kalau model lambat atau gagal, backend tetap melanjutkan game |
| `end` | `{"reason": "exit", "stats": {…}, "duration_ms": 41000}` | Layar hasil. Stream ditutup server setelah ini |

Detail field:

- `step.revealed`: sel yang **baru** diketahui di langkah itu, `[x, y, nilai]` (`0` jalan, `1` dinding). Tulis langsung ke `memory`; frontend tidak perlu menghitung kabut sendiri.
- `t_ms`: waktu animasi kumulatif. Backend mengirim event secepat mungkin, kadang berombongan (satu `move` bisa berisi sampai 40 `step` sekaligus). **Frontend yang mengantre dan memutar** dengan kecepatan tetap: 300 ms per `step`, 380 ms per `bump`.
- `move.result`: `moved`, `wall`, atau `exit`.
- `move.guided`: `true` kalau robot mengikuti petunjuk `Next:` dari backend.
- `move.overridden`: `true` kalau backend mengganti gerakan sia-sia dengan pilihan guru (hanya saat `MAZE_GUARD=override`). Tampilkan penanda kecil supaya pemain tahu ada koreksi.
- `end.reason`: `exit` (berhasil keluar), `stopped` (dihentikan / tidak ada penonton 60 detik), `limit` (AI macet 3 ronde atau 200 panggilan), `error` (hanya di riwayat game lama), `interrupted` (server restart).
- `end.duration_ms`: waktu nyata dari start sampai selesai (bukan durasi animasi; itu `stats.game_ms`).
- Komentar `:ping` dikirim setiap 15 detik supaya koneksi tidak diputus proxy. `EventSource` mengabaikannya.

### 4.2 Contoh pemakaian

```ts
type Cell = -1 | 0 | 1;
type Anim = { kind: "step"; x: number; y: number; revealed: [number, number, Cell][] }
          | { kind: "bump"; x: number; y: number; dir: string };

export function watchGame(gameId: string, ui: {
  onSnapshot(s: Snapshot): void;
  enqueue(a: Anim): void;            // diputar 300 ms per step, 380 ms per bump
  onThought(text: string): void;
  onThinking(on: boolean): void;
  onEnd(e: { reason: string; stats: Stats; duration_ms: number }): void;
}) {
  const es = new EventSource(`${API}/api/games/${gameId}/stream?api_key=${encodeURIComponent(KEY)}`);
  let gotSnapshot = false;
  const data = (e: Event) => JSON.parse((e as MessageEvent).data);

  es.addEventListener("snapshot", (e) => {
    // Hanya snapshot pertama yang dirender. Saat EventSource menyambung ulang,
    // event yang terlewat dikirim ulang dan cukup dimasukkan ke antrean.
    if (!gotSnapshot) ui.onSnapshot(data(e));
    gotSnapshot = true;
  });
  es.addEventListener("thinking", () => ui.onThinking(true));
  es.addEventListener("thought", (e) => ui.onThought(data(e).text));
  es.addEventListener("step", (e) => { const d = data(e); ui.enqueue({ kind: "step", ...d }); });
  es.addEventListener("bump", (e) => { const d = data(e); ui.enqueue({ kind: "bump", ...d }); });
  es.addEventListener("move", () => ui.onThinking(false));
  es.addEventListener("end", (e) => {
    ui.onEnd(data(e));
    es.close(); // WAJIB: tanpa ini EventSource akan terus menyambung ulang
  });
  return () => es.close();
}
```

### 4.3 Putus dan sambung ulang

- `EventSource` menyambung ulang sendiri dan mengirim header `Last-Event-ID`. Backend lalu mengirim `snapshot`, kemudian **semua event setelah id itu**. Tidak ada event yang hilang atau dobel.
- Snapshot tidak punya `id`, jadi tidak mengubah `Last-Event-ID` browser.
- Membuat `EventSource` baru (misalnya setelah reload) tidak bisa mengirim header. Pakai query: `…/stream?api_key=…&last_event_id=42`.
- Koneksi baru **tanpa** `last_event_id` → `snapshot` (keadaan sekarang) lalu hanya event baru. Cocok untuk penonton yang datang di tengah game.
- `last_event_id=0` → seluruh game diputar ulang dari awal. Dalam mode ini, pakai snapshot hanya untuk map (`grid`, `start`, `exit`, ukuran). Mulai robot dari `start` dengan kabut kosong, kecuali sel `start` dan 4 tetangganya yang sudah diketahui sejak awal (nilainya dari `grid`).
- `snapshot.seq` = nomor event terakhir yang sudah tercermin di snapshot. Event dengan `id <= seq` sudah termasuk di dalamnya.
- Setelah `end`, server menutup stream. Game yang sudah selesai bisa diputar ulang dari memori selama 5 menit. Sesudahnya event-nya sudah dihapus dari database (`DATA_PURGE_AFTER_MIN`, default 5 menit), jadi stream hanya berisi `snapshot` (posisi akhir) dan `end`.

### 4.4 Aturan waktu dari backend

| Aturan | Akibat untuk frontend |
|---|---|
| Game `ready` tidak di-start dalam 2 menit | Status `expired`. Minta pemain Generate lagi |
| Game berjalan tanpa satu pun stream terbuka selama 60 detik | Berakhir `stopped`. Jaga stream tetap terbuka selama game berjalan |
| 3 ronde berturut-turut tanpa langkah, atau 200 panggilan model (600 di `start-step`) | Berakhir `limit` |

---

## 5. Pengunjung situs

### 5.1 `POST /api/visits`

Panggil **sekali per kunjungan** (saat halaman dibuka), dengan `X-Session-Id` yang sama dengan game. Tanpa body.

```json
201 {"new_visitor": true, "first_visit_today": true, "date": "2026-12-01"}
```

- `new_visitor`: session ini belum pernah tercatat sebelumnya.
- `first_visit_today`: kunjungan pertama session ini hari ini (zona WIB).
- Maksimal 30 per menit per IP → `429 rate_limited`.

Supaya React Strict Mode atau render ulang tidak menghitung dua kali, simpan penanda di `sessionStorage`:

```ts
useEffect(() => {
  if (sessionStorage.getItem("maze_visit_sent")) return;
  sessionStorage.setItem("maze_visit_sent", "1");
  api("/api/visits", { method: "POST" }).catch(() => {});
}, []);
```

### 5.2 `GET /api/visits/stats?days=30`

`days` 1–365 (default 30). Hari dipotong menurut WIB (`timezone`).

```json
{
  "timezone": "+07:00",
  "total_visits": 1234,
  "unique_visitors": 456,
  "today": {"date": "2026-12-01", "visits": 40, "unique_visitors": 31, "new_visitors": 12},
  "daily": [
    {"date": "2026-11-02", "visits": 0, "unique_visitors": 0, "new_visitors": 0},
    …
    {"date": "2026-12-01", "visits": 40, "unique_visitors": 31, "new_visitors": 12}
  ]
}
```

| Field | Arti |
|---|---|
| `total_visits` | Semua kunjungan sejak awal (page view) |
| `unique_visitors` | Jumlah orang berbeda sejak awal (jumlah session unik) |
| `daily[].visits` | Kunjungan pada hari itu |
| `daily[].unique_visitors` | Orang berbeda yang berkunjung hari itu |
| `daily[].new_visitors` | Orang yang pertama kali berkunjung hari itu |

`daily` selalu berisi tepat `days` baris, dari yang terlama ke hari ini; hari tanpa kunjungan bernilai 0.

---

## 6. Error

Semua error JSON berbentuk:

```json
{ "error": { "code": "game_not_found", "message": "Game tidak ditemukan" } }
```

| HTTP | `code` | Kapan |
|---|---|---|
| 400 | `invalid_session` | `X-Session-Id` kosong atau bukan UUID |
| 400 | `invalid_body` | Body bukan JSON yang valid |
| 400 | `invalid_level` | Level selain yang tersedia |
| 400 | `invalid_difficulty` | `difficulty` selain `normal` / `hard` |
| 400 | `invalid_query` | `limit` / `days` di luar rentang |
| 401 | `unauthorized` | API key tidak ada atau salah |
| 403 | `not_owner` | `start`/`stop` game milik session lain |
| 404 | `game_not_found` | Game tidak ada (atau id bukan UUID) |
| 404 | `not_found` | Endpoint tidak ada |
| 409 | `invalid_state` | Misalnya `start` dua kali, atau `stop` game yang sudah selesai |
| 413 | – | Body lebih dari 4 KB (tanpa body JSON) |
| 429 | `too_many_active_games` | Session masih punya game berjalan, atau server penuh (20 game) |
| 429 | `rate_limited` | Terlalu sering membuat game / mencatat kunjungan |
| 503 | `llm_unavailable` | Model AI mati (saat create/start) |
| 503 | `store_unavailable` | Database tidak bisa diakses (riwayat, replay lama, visits) |
| 503 | `shutting_down` | Server sedang restart |

Saran tampilan: `429`/`503` → toast "coba lagi sebentar"; game berstatus `expired` → tombol Generate lagi.

---

## 7. `GET /health`

Tanpa API key. Untuk banner "server/AI sedang tidak tersedia".

```json
200 {"status": "ok", "llm": "up", "mongo": "up", "mode": "http", "farm_llm": "up", "farm_llm_mode": "http", "post_llm": "up", "post_llm_mode": "http"}
503 {"status": "degraded", "llm": "down", "mongo": "up", "mode": "http", "farm_llm": "up", "farm_llm_mode": "http", "post_llm": "up", "post_llm_mode": "http"}
```

`mode: "mock"` berarti backend memakai guru bawaan, bukan model sungguhan (untuk development).

---

## 8. Checklist integrasi

- [ ] `NEXT_PUBLIC_MAZE_API_URL` dan `NEXT_PUBLIC_MAZE_API_KEY` di env Vercel.
- [ ] Origin frontend terdaftar di `CORS_ORIGINS` backend.
- [ ] `X-Session-Id` dari `localStorage` di semua request REST.
- [ ] Stream dibuka sebelum `start`; `api_key` lewat query.
- [ ] Antrean animasi: 300 ms per `step`, 380 ms per `bump`; `revealed` ditulis ke `memory`.
- [ ] `es.close()` saat `end` dan saat komponen di-unmount.
- [ ] Hanya snapshot pertama yang dirender; snapshot saat reconnect diabaikan.
- [ ] `POST /api/visits` sekali per kunjungan (penanda `sessionStorage`).
- [ ] Semua kode error di bagian 6 punya tampilan.
