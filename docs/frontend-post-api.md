# Tukang Pos — Panduan API untuk Frontend

> Versi 2 · 20 Desember 2026 · untuk `pixel-maze-web`
> Semua kode di bagian 2 dan 3 sudah diuji lewat proxy Next.js → backend → model asli.
> Spesifikasi backend: [`maze-rust-backend-requirements-v3-tukang-pos.md`](../maze-rust-backend-requirements-v3-tukang-pos.md). Session dan bentuk error sama dengan Maze: [`frontend-api.md`](./frontend-api.md).

## 1. Ringkasan

Ada **satu ban berjalan** untuk semua pengunjung. Backend memilih pesan (kiriman pengunjung dulu, kalau kosong teks acak), menanyakannya ke model sekali, lalu mengirim hasil yang sama ke semua browser. Frontend hanya menggambar.

```
new EventSource("/api/maze/post/stream")
  → "snapshot"  gambar semuanya
  → "item"      pesan baru di ban, keputusannya sudah ikut
  → "queue"     antrian berubah
```

| Browser memanggil (lewat proxy) | Backend | Fungsi |
|---|---|---|
| `GET /api/maze/post` | `GET /api/post` | Snapshot |
| `GET /api/maze/post/stream` | `GET /api/post/stream` | Event live (SSE) |
| `POST /api/maze/post/messages` | `POST /api/post/messages` | Kirim pesan → `202` |
| `DELETE /api/maze/post/messages/{id}` | `DELETE /api/post/messages/{id}` | Batalkan pesan sendiri → `204` tanpa body |
| tidak diteruskan | `POST /api/post/admin/clear-queue` · `/purge` | Admin (bagian 9) |

## 2. Buka endpoint di proxy (wajib)

`app/api/maze/[...path]/route.ts` hanya meneruskan endpoint yang terdaftar. Tanpa perubahan ini, semua endpoint Tukang Pos dijawab `404 not_found` ("Unknown endpoint"):

```diff
-type Route = { method: "GET" | "POST"; path: RegExp; query?: string[]; stream?: true; open?: true };
+type Route = { method: "GET" | "POST" | "DELETE"; path: RegExp; query?: string[]; stream?: true; open?: true };
```

```diff
   { method: "GET", path: /^farms\/main\/stream$/, stream: true },
+  // Tukang Pos: satu ban bersama. `post/admin/*` butuh X-Admin-Key dan sengaja tidak diteruskan.
+  { method: "GET", path: /^post$/ },
+  { method: "GET", path: /^post\/stream$/, query: ["last_event_id"], stream: true },
+  { method: "POST", path: /^post\/messages$/ },
+  { method: "DELETE", path: /^post\/messages\/u_[0-9a-z]{12}$/ },
   { method: "POST", path: /^visits$/ },
```

```diff
-export { proxy as GET, proxy as POST };
+export { proxy as GET, proxy as POST, proxy as DELETE };
```

## 3. Klien: `lib/post/api.ts`

Salin apa adanya. Memakai `getSessionId` dan `ApiError` dari `lib/maze/api.ts`.

```ts
/**
 * Klien Tukang Pos di pixel-maze-backend. Satu ban berjalan, ditonton semua pengunjung.
 * Rujukan: docs/frontend-post-api.md di repo backend. Lewat proxy /api/maze/* seperti Maze.
 */
import { ApiError, getSessionId, REQUEST_TIMEOUT_MS } from "@/lib/maze/api";

const BASE = "/api/maze/post";
export const POST_STREAM_URL = `${BASE}/stream`;

export type Verdict = "spam" | "ham";
export type SpamCategory = "scam" | "phishing" | "promo" | "gambling" | "loan";
export type Category = SpamCategory | "none";

export type PostResult = {
  verdict: Verdict;
  /** 0–1. null = model tidak memberi angka (p_missing) */
  p_spam: number | null;
  /** null = spam tanpa kategori yang jelas */
  category: Category | null;
  /** nama kategori dalam bahasa Indonesia */
  category_id: string | null;
  /** model = jawaban model; fallback = aturan kata; mock = backend tanpa model */
  source: "model" | "fallback" | "mock";
  reason: "timeout" | "llm_down" | "bad_output" | null;
  p_missing: boolean;
  latency_ms: number | null;
};

export type PostItem = {
  id: string;
  /** nomor urut sejak server start: pakai ini sebagai key, bukan id */
  seq: number;
  origin: "user" | "random";
  name: string | null;
  text: string;
  words: number;
  display_ms: number;
  shown_at: string;
  result: PostResult;
  /** kunci jawaban, hanya untuk origin "random" */
  truth: { label: Verdict; category: Category } | null;
};

export type PostQueue = { length: number; ids: string[] };

export type PostStats = {
  since: string;
  items: number;
  user_items: number;
  by_source: Record<PostResult["source"], number>;
  random_scored: number;
  random_correct: number;
  random_accuracy: number | null;
  spam_shredded: number;
  ham_delivered: number;
  avg_latency_ms: number | null;
};

export type PostSnapshot = {
  status: "running" | "paused";
  threshold: number;
  categories: Record<Category, string>;
  current: (PostItem & { elapsed_ms: number }) | null;
  /** terbaru dulu, tanpa `current` */
  history: PostItem[];
  queue: PostQueue;
  stats: PostStats;
  limits: { max_chars: number; cooldown_sec: number; max_pending: number };
};

/** Data tiap event SSE. */
export type PostEvents = {
  snapshot: PostSnapshot;
  item: PostItem;
  queue: PostQueue;
  stats: PostStats;
  paused: object;
  resumed: object;
  purge: object;
};
export type PostEventName = keyof PostEvents;

export const POST_EVENTS = [
  "snapshot",
  "item",
  "queue",
  "stats",
  "paused",
  "resumed",
  "purge",
] as const satisfies readonly PostEventName[];

export type Sent = { id: string; position: number; eta_ms: number };

export class PostError extends ApiError {
  constructor(
    status: number,
    code: string,
    message: string,
    /** hanya untuk code "rate_limited" */
    public retryAfterSec: number | null = null,
  ) {
    super(status, code, message);
    this.name = "PostError";
  }
}

async function call(path: string, init: RequestInit): Promise<Response> {
  let res: Response;
  try {
    res = await fetch(`${BASE}${path}`, {
      ...init,
      cache: "no-store",
      signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS),
      headers: { Accept: "application/json", "X-Session-Id": getSessionId(), ...init.headers },
    });
  } catch (err) {
    const late = err instanceof DOMException && err.name === "TimeoutError";
    throw new PostError(0, late ? "timeout" : "network", "request failed");
  }
  if (res.ok) return res;
  const body: { error?: { code?: string; message?: string; retry_after_sec?: number } } | null = await res
    .json()
    .catch(() => null);
  const e = body?.error;
  throw new PostError(res.status, e?.code ?? `http_${res.status}`, e?.message ?? res.statusText, e?.retry_after_sec ?? null);
}

/** Kirim pesan. `name` boleh kosong: backend memberi nama Pengunjung-XXXX. */
export async function sendMessage(text: string, name?: string): Promise<Sent> {
  const res = await call("/messages", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(name?.trim() ? { text, name } : { text }),
  });
  return res.json();
}

/** Batalkan pesan sendiri yang masih menunggu (204, tanpa body). */
export async function cancelMessage(id: string): Promise<void> {
  await call(`/messages/${id}`, { method: "DELETE" });
}

/** Panjang pesan seperti yang dihitung backend: per karakter Unicode, bukan text.length. */
export const countChars = (text: string) => [...text.trim()].length;

/**
 * Setelah EventSource gagal, minta snapshot sekali untuk tahu alasannya.
 * null = ban sebenarnya bisa dijangkau.
 */
export async function postErrorCode(): Promise<string | null> {
  try {
    const body: { status?: string } = await (await call("", {})).json();
    return body.status === "disabled" ? "post_disabled" : null;
  } catch (err) {
    return err instanceof PostError ? err.code : "network";
  }
}

/** Milidetik per kata. 230 ms, lebih cepat untuk pesan panjang supaya cap sempat terlihat. */
export const msPerWord = (item: PostItem) => Math.min(230, (item.display_ms - 3_000) / item.words);
```

## 4. Kirim dan batalkan pesan

```json
POST /api/maze/post/messages        (header X-Session-Id)
{"text": "Your parcel is on hold, pay the fee at parcel-fee.site", "name": "Dina"}

202 {"id": "u_52q8p7q4s4hc", "position": 1, "eta_ms": 1807}
```

- `text`: 1–280 karakter (`limits.max_chars`). Emoji dihitung per karakter Unicode, jadi pakai `countChars()`, bukan `text.length`.
- `name`: opsional, 1–20 karakter huruf, angka, spasi, `_`, `-`. Kosong atau tidak valid → `Pengunjung-XXXX`, tanpa error.
- Satu pengunjung: jeda 10 detik antar kiriman, maksimal 2 pesan menunggu. Satu IP: 6 pesan per menit.

Melacak pesan sendiri, simpan `id` dari jawaban:

| Keadaan | Tandanya |
|---|---|
| Menunggu | `id` ada di `queue.ids`. Posisinya = urutan di situ (pertama = berikutnya). Boleh dibatalkan |
| Sedang diproses (±2 detik) | `id` hilang dari `queue.ids`, `item` belum datang. `DELETE` → `409 already_processing` |
| Tampil | `item` dengan `id` itu |
| Dibuang | `id` hilang dan tidak pernah tampil: menunggu > 10 menit, atau dibersihkan admin |

`eta_ms` adalah perkiraan kasar. Event `queue` hanya berisi id: teks pesan baru terlihat saat tampil.

## 5. Snapshot

```json
{
  "status": "running",
  "threshold": 0.78,
  "categories": {"scam": "penipuan", "phishing": "pancingan data", "promo": "iklan", "gambling": "judi", "loan": "pinjol", "none": "aman"},
  "current": {"…": "item (bagian 6)", "elapsed_ms": 2310},
  "history": ["item yang sudah selesai, terbaru dulu, maks 20"],
  "queue": {"length": 2, "ids": ["u_xxn1xvnypccz", "u_xprdgjhmah12"]},
  "stats": {"…": "di bawah"},
  "limits": {"max_chars": 280, "cooldown_sec": 10, "max_pending": 2}
}
```

| Field | Arti |
|---|---|
| `status` | `running` · `paused` (1 menit tanpa penonton, lanjut sendiri begitu stream dibuka). `GET` juga bisa menjawab `{"status": "disabled"}` saja: modul dimatikan, sembunyikan bagian ini |
| `current` | Pesan di ban, atau `null` (baru mulai, `paused`, atau baru di-`purge`) |
| `history` | Tidak termasuk `current` |
| `stats.random_accuracy`, `stats.avg_latency_ms` | `null` selama belum ada data. `random_accuracy` hanya menghitung teks acak yang diputuskan model |

## 6. Item

```json
{
  "id": "u_52q8p7q4s4hc", "seq": 2, "origin": "user", "name": "Dina",
  "text": "Your parcel is on hold, pay the fee at parcel-fee.site",
  "words": 10, "display_ms": 6300, "shown_at": "2026-12-20T07:07:06.480Z",
  "result": {
    "verdict": "spam", "p_spam": 0.9152, "category": "phishing", "category_id": "pancingan data",
    "source": "model", "reason": null, "p_missing": false, "latency_ms": 142
  },
  "truth": null
}
```

| Field | Arti |
|---|---|
| `seq` | **Pakai ini sebagai `key`.** `id` teks acak (`r001`–`r157`) berulang |
| `origin` | `user` · `random` (`name` = `null`) |
| `result.verdict` | **Pakai ini untuk cap.** Jangan membandingkan `p_spam` dengan `threshold` sendiri |
| `result.p_spam` | 0–1, untuk jarum meteran. `null` kalau model tidak memberi angka |
| `result.category` | Kunci `categories`. `null` = spam tanpa kategori: tampilkan "spam (kategori ?)" |
| `result.category_id` | Nama kategori dalam bahasa Indonesia |
| `result.source` | `model` · `fallback` (model terlambat, mati, atau jawabannya rusak) · `mock` |
| `result.reason` | Hanya untuk `fallback`: `timeout` · `llm_down` · `bad_output` |
| `truth` | Kunci jawaban teks acak `{label, category}`, untuk "robot benar/salah". `null` untuk kiriman pengunjung |

Pada `fallback` dan `mock`, keputusan berasal dari aturan kata, bukan dari `threshold`. `verdict` bisa `spam` padahal `p_spam` 0,55. Sembunyikan garis ambang di meteran kalau `source` bukan `model`.

## 7. Event SSE dan koneksi

| Event | Data | Yang dilakukan |
|---|---|---|
| `snapshot` | Bagian 5 | **Ganti seluruh keadaan**, kapan pun datang |
| `item` | Bagian 6 | `current` lama pindah ke riwayat, yang baru mulai tampil |
| `queue` | `{length, ids}` | Ganti antrian |
| `stats` | Sama dengan `snapshot.stats` | Ganti statistik |
| `paused` / `resumed` | `{}` | Saat `paused`, pindahkan `current` ke riwayat |
| `purge` | `{}` | Hapus semua pesan di layar saat itu juga. Disusul `snapshot` |

Pola koneksinya sama dengan `lib/farm/store.ts`, dengan tiga perbedaan:

- **`SILENCE_MS` minimal 30.000**, bukan 10.000 seperti kebun. Event Tukang Pos hanya datang saat pesan berganti, jadi sunyi sampai ±16 detik itu normal. Dengan 10 detik, stream akan terus diputus dan disambung ulang.
- Setelah sambung ulang, beberapa `item` bisa datang sekaligus. Tampilkan yang terakhir (`seq` terbesar), sisanya langsung ke riwayat.
- Kalau `postErrorCode()` mengembalikan `post_disabled`, perlakukan seperti `farm_disabled`.

Buka stream hanya saat bagian ini terlihat. Tanpa penonton, ban berhenti dan model tidak dipanggil.

## 8. Animasi satu pesan

`item` sudah membawa hasil akhirnya. Kata demi kata, jarum, dan cap murni animasi di frontend selama `display_ms`:

```ts
const per = msPerWord(item);                       // ≤ 230 ms
const read = Math.min(item.words, Math.floor(t / per) + 1);
const stamped = t > item.words * per + 300;        // cap muncul, jarum berhenti di p_spam
```

- `t` dihitung dari saat event diterima. Untuk `snapshot.current`, mulai dari `elapsed_ms`.
- Jangan memakai `shown_at` untuk menghitung `t`: jam pengunjung bisa berbeda dengan jam server.
- `msPerWord()` perlu karena `display_ms` dibatasi 12 detik. Pesan 60 kata dengan 230 ms per kata butuh 13,8 detik, jadi capnya tidak akan sempat muncul.
- Potong kata dengan `text.split(/\s+/).filter(Boolean)`; jumlahnya sama dengan `words`.

## 9. Wajib di tampilan

- `text` dan `name` ditulis pengunjung lain: tampilkan sebagai **teks biasa** (`{item.text}`). Tanpa `dangerouslySetInnerHTML`, tanpa markdown, link tidak bisa diklik.
- Teks boleh berisi baris baru dan kata sangat panjang: `whitespace-pre-wrap break-words`.
- Dekat kotak kirim: "Pesanmu akan terlihat oleh semua pengunjung. Jangan tulis data pribadi." (Inggris: "Everyone on this site will see your message. Don't include personal information.")
- Cantumkan bahwa layanan ini tunduk pada [Gemma Prohibited Use Policy](https://ai.google.dev/gemma/prohibited_use_policy).

## 10. Error

| HTTP | `code` | Kapan | Teks untuk pengunjung |
|---|---|---|---|
| 400 | `bad_request` | Body bukan `{text, name?}` | The message couldn't be read. |
| 400 | `bad_text` | Ada karakter kontrol | The message contains characters that aren't allowed. |
| 400 | `empty` | Kosong setelah di-trim | Write a message first. |
| 400 | `too_long` | Lebih dari `limits.max_chars` | Keep it under 280 characters. |
| 400 | `invalid_session` | `X-Session-Id` bukan UUID | sama dengan Maze |
| 404 | `message_not_found` | Batal: tidak ada, kedaluwarsa, atau milik orang lain | That message is no longer in line. |
| 409 | `already_processing` | Batal: sudah diambil ban | Too late, the robot is already reading it. |
| 422 | `message_rejected` | Berisi kata terlarang | That message can't be shown here. |
| 429 | `rate_limited` | Terlalu cepat. `error.retry_after_sec` = sisa detik (`PostError.retryAfterSec`) | Wait {n} seconds before sending another. |
| 429 | `too_many_pending` | Sudah 2 pesan menunggu | You already have 2 messages in line. |
| 429 | `queue_full` | Antrian penuh (50) | The line is full. Try again in a minute. |
| 503 | `post_disabled` | Modul dimatikan | sembunyikan bagian ini |
| 503 | `shutting_down` | Server restart | sama dengan Maze |

```json
429 {"error": {"code": "rate_limited", "message": "Terlalu sering mengirim pesan, coba lagi 10 detik lagi", "retry_after_sec": 10}}
```

`GET /api/maze/health` juga berisi `post_llm` (`up` · `down` · `off`) dan `post_llm_mode` (`http` · `mock`). `post_llm: "down"` tidak membuat `status` menjadi `degraded`, karena ban tetap berjalan dengan aturan kata.

## 11. Menguji di laptop

### Menjalankan server uji

Alamatnya `http://127.0.0.1:8080`, sama dengan `MAZE_API_URL` di `.env.local` frontend. Jangan memakai `MONGODB_URI` dari `.env`: dua backend tidak boleh berbagi satu database.

```bash
# terminal 1: database sementara
mkdir -p /tmp/maze-dev-db && mongod --dbpath /tmp/maze-dev-db --port 27999 --bind_ip 127.0.0.1

# terminal 2: model Tukang Pos (folder spam-gemma3-270m)
scripts/start.sh

# terminal 3: backend (folder pixel-maze-backend). Maze dan Kebun memakai mock
MONGODB_URI=mongodb://127.0.0.1:27999 MONGODB_DB_NAME=maze_dev ADMIN_KEY=dev-admin \
  LLM_MODE=mock FARM_LLM_MODE=mock POST_LLM_MODE=http cargo run --release
```

Tanpa terminal 2, pakai `POST_LLM_MODE=mock`: API-nya sama, `result.source` menjadi `mock`.

### Memancing setiap keadaan

Perintah ini langsung ke backend, dijalankan dari folder `pixel-maze-backend`:

```bash
KEY=$(sed -n 's/^API_KEY=//p' .env); API=http://127.0.0.1:8080/api/post

# antrian berisi 5 pesan dari 5 pengunjung berbeda
for i in 1 2 3 4 5; do
  curl -s -H "X-API-Key: $KEY" -H "X-Session-Id: $(uuidgen)" -H "X-Forwarded-For: 10.0.0.$i" \
    -d "{\"text\": \"Pesan uji nomor $i, klik link ini untuk hadiah\", \"name\": \"Penguji $i\"}" $API/messages; echo
done

# event purge, dan mengosongkan antrian
curl -s -X POST -H "X-API-Key: $KEY" -H "X-Admin-Key: dev-admin" $API/admin/purge
curl -s -X POST -H "X-API-Key: $KEY" -H "X-Admin-Key: dev-admin" $API/admin/clear-queue
```

| Keadaan | Cara |
|---|---|
| `rate_limited` | Kirim dua kali dalam 10 detik |
| `too_many_pending` | Isi antrian dengan skrip di atas, lalu kirim 3 kali dari browser dengan jeda 10 detik |
| `paused` → `resumed` | Tutup semua tab selama 1 menit, lalu buka lagi |
| `fallback`, `reason: "timeout"` | Jalankan backend dengan `POST_DECISION_DEADLINE_MS=1` |
| `fallback`, `reason: "llm_down"` | Hentikan terminal 2, tunggu 10 detik |
| `disabled` | Jalankan backend dengan `POST_ENABLED=false` |

Contoh yang diputuskan dengan benar oleh model: "Akun bank Anda diblokir. Kirim kode OTP segera agar aktif kembali." (spam, phishing) dan "Bu, nanti sore ada rapat warga jam 4 ya." (aman). Yang saat ini **salah** (lolos sebagai aman): pesan "teman lama pinjam uang" dan "ongkir paket tertahan". Itu kelemahan model, bukan bug frontend.

## 12. Checklist

- [ ] Proxy: 4 endpoint baru dan `export … proxy as DELETE`
- [ ] `key={item.seq}`, cap dari `result.verdict`
- [ ] Setiap `snapshot` mengganti semuanya; `purge` menghapus semua pesan di layar
- [ ] `SILENCE_MS` ≥ 30 detik
- [ ] `current`, `p_spam`, `category`, `name`, `truth`, `random_accuracy` bisa `null`
- [ ] Teks pengunjung sebagai teks biasa, dengan pemberitahuan di dekat kotak kirim
- [ ] Hitungan mundur dari `retryAfterSec` setelah `rate_limited`
