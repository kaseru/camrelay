# camrelay

Ultra-light Rust relay that pulls live video from one or more Dahua NVRs and serves it to any phone browser — with login, admin/viewer roles and per-camera permissions. No transcoding, single static binary, runs on Debian x86_64, ARM and OpenWrt MIPS routers (e.g. Xiaomi R3, 128MB RAM).

Server Rust siêu nhẹ, lấy hình trực tiếp từ một hoặc nhiều đầu thu Dahua và phát ra trình duyệt điện thoại. Có đăng nhập, vai trò admin và người xem, phân quyền theo từng camera. Không chuyển mã, chỉ một file chạy tĩnh, chạy được trên Debian x86_64, ARM và router OpenWrt MIPS (ví dụ Xiaomi R3 RAM 128MB).

UI languages / Ngôn ngữ giao diện: English, Tiếng Việt. Plan / Kế hoạch: [plans/CAMRELAY_PLAN.md](plans/CAMRELAY_PLAN.md).

---

## English

### How it works

```
phone browser ──HTTPS──> reverse proxy / tunnel ──HTTP──> camrelay ──RTSP (or RTSP over HTTP)──> NVR
                                                           (LAN)                                  (never exposed)
```

- One connection per camera to the NVR, shared by every viewer; dropped 30 s after the last viewer leaves.
- H.264 and H.265 are repackaged into fragmented MP4 and sent over WebSocket; the page plays them with Media Source Extensions (`ManagedMediaSource` on iPhone, iOS 17.1+). Nothing is decoded or re-encoded, so H.265 only plays on devices that can decode it (iPhone, Mac, most recent Android and Windows); others are told to use the sub stream.
- On phones the page offers "Add to home screen" (one tap on Android Chrome over HTTPS, step-by-step help on iPhone) so camrelay opens like an app.
- Works when the NVR only exposes its web port (80): RTSP tunnelled over HTTP.
- Each NVR is independent: one that is offline or has a wrong password never slows the others. A wrong NVR password is tried **once** and then blocked until an admin changes it, so the NVR never locks the account.
- Everything (settings, NVRs, cameras, users) lives in one JSON file written atomically with mode 600, only when an admin changes something. Sign-ins are HMAC-signed cookies (key in that file), so a restart does not sign anyone out; logs stay in RAM.

### Install (one command)

As root, on Debian/Ubuntu (systemd) or OpenWrt (procd), on x86_64, aarch64, armv7 or mipsel. The last number is the port:

```sh
curl -fsSL https://github.com/kaseru/camrelay/releases/latest/download/install.sh | sh -s -- 8080
# OpenWrt has wget instead of curl:
wget -qO- https://github.com/kaseru/camrelay/releases/latest/download/install.sh | sh -s -- 8080
```

The script picks the binary for your CPU, checks its SHA-256, installs it as a service, starts it and enables it on boot (it restarts by itself if it crashes). Settings live in `/etc/camrelay/` (on OpenWrt also added to `/etc/sysupgrade.conf`).

- Listens on all addresses on Debian, and only on the LAN IP on OpenWrt. Pass an IP as the second argument to change it: `sh -s -- 8080 127.0.0.1`.
- Upgrade: in the admin page, Status › Software version › **Update** (downloads the release for your CPU, checks its SHA-256, restarts). Or run the install command again, without a port it keeps the current address; settings are kept either way. Pin a version with `CAMRELAY_VERSION=v0.1.0`.
- Remove: `sh install.sh uninstall` (add `--purge` to also delete settings).
- Logs: `journalctl -u camrelay -f` (Debian) or `logread -e camrelay` (OpenWrt).
- On OpenWrt without HTTPS support: `opkg update && opkg install ca-bundle libustream-mbedtls` first.

### First run

1. Open `http://<server>:8080` **from the local network** and create the admin account (this page refuses requests from the Internet).
2. Settings › NVRs › *Add NVR*: address, port, connection type (*RTSP over HTTP*, port 80, or *direct RTSP*, port 554) and a **view-only** NVR account.
3. *Test connection* lists the channels with codec and resolution (it only sends DESCRIBE; nothing on the NVR is changed). Tick the channels to add.
4. Settings › Users: add viewers and grant whole NVRs (cameras added later are included) or single cameras.

### Command line

```
camrelay [serve] [--listen 127.0.0.1:8080] [--config /etc/camrelay/config.json]
                 [--trust-proxy 10.0.0.5,127.0.0.1] [--max-streams N]
camrelay record <rtsp://user:pass@host/path | http://user:pass@host/path> [--secs 30] [--out out.mp4]
camrelay --version
```

- `--trust-proxy`: only these peers may set `X-Forwarded-For` / `X-Real-IP` / `CF-Connecting-IP` and `X-Forwarded-Proto` (used for login lockout, the local-only setup page and `Secure` cookies).
- `--max-streams`: cameras streaming at once (default 4 on MIPS, 16 elsewhere; can also be set in Settings › Status). Above it viewers see "server is busy".
- `record` is a test tool: it writes N seconds of a stream to an MP4 file, reconnecting as needed.

### Putting it on the Internet (built-in Cloudflare Tunnel, no open port)

camrelay has a Cloudflare Tunnel client built in (via [libcfd](https://github.com/PeronGH/libcfd)), so nothing else has to run, even on a 128 MB router:

1. The domain must use Cloudflare's name servers.
2. Cloudflare dashboard ([dash.cloudflare.com](https://dash.cloudflare.com/?to=/:account/tunnels)) › **Networking › Tunnels** › *Create Tunnel*, enter a name, *Create Tunnel*. Under *Install and Run*, copy the command (it contains the token). You do **not** need to run it or install `cloudflared`.
3. camrelay › Settings › *Remote access*: paste the token (or the whole command line) and press *Connect*. When the dashboard shows the tunnel as connected, select *Continue* there.
4. In the tunnel's **Routes** tab: *Add route* › *Published application*: a subdomain, your domain, and Service URL `http://localhost:8080` (camrelay answers it in-process; the URL is not dialed).
5. Open `https://cam.example.com`.

Everything leaving through the tunnel is encrypted once per viewer. Run `camrelay bench` on the device to see how much it can carry (it prints Mbit/s and an estimate of sub streams). The Cloudflare edge only accepts AES-GCM. On MIPS routers camrelay uses OpenSSL's MIPS AES-GCM for the tunnel (about 3x ring there; on a Xiaomi R3, three H.265 main streams through the tunnel take about 36% CPU). Main streams through the tunnel are still heavy for such routers, so prefer sub streams there. Other CPUs use ring, which has fast AES-GCM code for them.

You can still use an external `cloudflared` or reverse proxy instead: a proxy on the same machine (127.0.0.1) is always trusted for the visitor's IP; add others with `--trust-proxy`. Never port-forward straight to camrelay or to the NVR.

### Development

```sh
cargo test                          # unit tests
python3 scripts/check_i18n.py       # en/vi dictionaries in sync, no hard-coded text
cargo build --release && cargo build --release --example fakenvr
python3 scripts/e2e_test.py         # full flow against a fake NVR (needs ffmpeg)
```

`examples/fakenvr.rs` is a fake Dahua NVR (direct RTSP + RTSP over HTTP, digest auth) that loops an H.264 file — handy without hardware.

### Measurements

| Platform | Case | RAM | CPU |
|---|---|---|---|
| macOS x86_64 (dev box, release build) | idle | 7 MB RSS (mostly system libraries) | – |
| macOS x86_64 (dev box, release build) | 4 sub streams, 6 viewers | 18 MB RSS | 0.3 % |
| Xiaomi R3 (mipsel) | 1 sub stream, 3 viewers | *to be measured* (target ≤ 12 MB) | *target ≤ 25 %* |
| Xiaomi R3 (mipsel) | 4 sub streams from 2 NVRs | *to be measured* (target ≤ 16 MB) | |

Binary size: 0.8 MB (macOS x86_64 release). CI fails a build over 3 MB.

---

## Tiếng Việt

### Cách hoạt động

- Mỗi camera chỉ có **một** kết nối tới đầu thu, dùng chung cho mọi người xem; không còn ai xem thì ngắt sau 30 giây.
- Luồng H.264 và H.265 được đóng gói lại thành fMP4 và gửi qua WebSocket; trang web phát bằng Media Source Extensions (iPhone dùng `ManagedMediaSource`, cần iOS 17.1 trở lên). Không giải mã, không mã hoá lại, nên H.265 chỉ xem được trên máy có bộ giải mã H.265 (iPhone, Mac, đa số Android/Windows đời mới); máy khác được nhắc chuyển sang luồng phụ.
- Trên điện thoại có nút "Thêm vào màn hình chính" để mở camrelay như một app (Android Chrome qua HTTPS: một chạm; iPhone: có hướng dẫn từng bước).
- Đầu thu chỉ mở cổng web (80) vẫn lấy được hình nhờ RTSP qua HTTP.
- Các đầu thu độc lập nhau. Sai mật khẩu đầu thu thì server chỉ thử **một lần** rồi dừng tới khi admin sửa, để đầu thu không khoá tài khoản.
- Cấu hình, đầu thu, camera, người dùng nằm trong một file JSON, ghi an toàn (file tạm rồi đổi tên), quyền 600, chỉ ghi khi admin thay đổi. Phiên đăng nhập và log chỉ ở RAM.

### Cài đặt (một lệnh)

Chạy bằng quyền root trên Debian/Ubuntu hoặc OpenWrt. Số cuối cùng là cổng:

```sh
curl -fsSL https://github.com/kaseru/camrelay/releases/latest/download/install.sh | sh -s -- 8080
# OpenWrt (Xiaomi R3) không có curl thì dùng wget:
wget -qO- https://github.com/kaseru/camrelay/releases/latest/download/install.sh | sh -s -- 8080
```

Script tự chọn bản đúng loại máy, kiểm mã SHA-256, cài thành dịch vụ, chạy ngay và **tự khởi động cùng máy** (chết thì tự chạy lại). Cấu hình nằm ở `/etc/camrelay/` (trên OpenWrt được giữ khi nâng cấp firmware).

- Debian nghe mọi địa chỉ; OpenWrt chỉ nghe IP LAN của router. Muốn đổi thì thêm IP: `sh -s -- 8080 127.0.0.1`.
- Nâng cấp: trong trang quản trị, Trạng thái › Phiên bản phần mềm › **Cập nhật** (tự tải bản đúng loại máy, kiểm SHA-256, khởi động lại). Hoặc chạy lại lệnh cài, không ghi cổng thì giữ nguyên địa chỉ đang dùng; cấu hình luôn được giữ.
- Gỡ: `sh install.sh uninstall` (thêm `--purge` để xoá luôn cấu hình).
- Xem log: `journalctl -u camrelay -f` (Debian) hoặc `logread -e camrelay` (OpenWrt).

### Lần chạy đầu

1. Mở `http://<server>:8080` **từ mạng nội bộ**, tạo tài khoản quản trị (trang này từ chối truy cập từ Internet).
2. Quản trị › Đầu thu › *Thêm đầu thu*: địa chỉ, cổng, cách kết nối (*RTSP qua HTTP* cổng 80 hoặc *RTSP trực tiếp* cổng 554) và một tài khoản **chỉ-xem** trên đầu thu.
3. *Thử kết nối* liệt kê các kênh kèm codec và độ phân giải (chỉ gửi lệnh DESCRIBE, không đổi gì trên đầu thu). Đánh dấu kênh cần thêm.
4. Quản trị › Người dùng: thêm người xem, cấp quyền cả đầu thu (gồm camera thêm sau) hoặc từng camera.

### Đưa ra Internet bằng Cloudflare Tunnel có sẵn (không mở port)

camrelay có sẵn Cloudflare Tunnel bên trong, không cần cài `cloudflared`, chạy được cả trên router 128MB:

1. Tên miền phải đang dùng name server của Cloudflare.
2. Trang Cloudflare ([dash.cloudflare.com](https://dash.cloudflare.com/?to=/:account/tunnels)) › **Networking › Tunnels** › *Create Tunnel*, đặt tên, bấm *Create Tunnel*. Ở mục *Install and Run*, chép lệnh (trong đó có token). **Không cần** chạy lệnh hay cài cloudflared.
3. camrelay › Quản trị › *Truy cập từ xa*: dán token (hoặc nguyên dòng lệnh), bấm *Kết nối*. Khi trang Cloudflare báo tunnel đã kết nối, bấm *Continue* bên đó.
4. Trong tab **Routes** của tunnel: *Add route* › *Published application*: nhập subdomain, chọn tên miền, *Service URL* điền `http://localhost:8080`.
5. Mở `https://cam.tenmien.com`.

Mọi dữ liệu ra tunnel được mã hoá, mỗi người xem một lần. Chạy `camrelay bench` trên máy để biết máy chở được bao nhiêu (in ra Mbit/s và số luồng phụ ước tính). Cloudflare chỉ nhận AES-GCM. Trên router MIPS, camrelay dùng AES-GCM của OpenSSL viết riêng cho MIPS (nhanh khoảng 3 lần ring; trên Xiaomi R3, 3 luồng chính H.265 qua tunnel tốn khoảng 36% CPU). Luồng chính qua tunnel vẫn nặng với các router này, nên dùng luồng phụ.

### Số đo

Xem bảng ở phần tiếng Anh. Số đo trên Xiaomi R3 cần chạy thử trên máy thật (giai đoạn 7 của plan).

## Third-party code

`vendor/openssl/` holds AES (MIPS assembly) and GHASH code from OpenSSL 3.5.5, used only in MIPS builds, under the Apache License 2.0 (`vendor/openssl/LICENSE.txt`).
