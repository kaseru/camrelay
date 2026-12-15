# Plan camrelay: server Rust chuyển tiếp camera Dahua ra web

## Vấn đề

1. **Đầu thu Dahua đời cũ không an toàn khi ra Internet.** Nhiều model firmware 2019–2021 dính lỗi vượt qua đăng nhập (CVE-2021-33044/33045) và không còn bản vá. Mở P2P (Easy4ip) hay port forward là bị khai thác: kẻ tấn công tự tạo tài khoản admin.
2. **Tắt P2P thì app điện thoại (DMSS/gDMSS) không xem từ xa được nữa.**
3. **Bắt mọi người cài VPN không thực tế.** Người xem có đủ loại điện thoại và không rành kỹ thuật.
4. **Phần mềm chuyển tiếp có sẵn quá nặng cho router.** go2rtc, Frigate, MediaMTX viết bằng Go hoặc Python, file chạy 15–30MB, RAM 30MB trở lên. Router OpenWrt 128MB thường chỉ còn vài chục MB trống. Chúng cũng không có phân quyền người xem theo camera.
5. **Đầu thu hay nằm sau NAT chỉ mở cổng web (80) và cổng SDK (37777).** Không có cổng RTSP 554, nên phần lớn công cụ không lấy được hình nếu không chỉnh router.

## Mục tiêu

Một file chạy duy nhất đặt trong mạng LAN. Nó lấy hình từ đầu thu và phát ra trang web có đăng nhập. Người xem mở link trên điện thoại bất kỳ là xem được, còn đầu thu vẫn bị chặn ra Internet.

Đo bằng:
- Mở link qua 4G, đăng nhập, sau **≤ 3 giây** có hình. Độ trễ so với thực tế **≤ 2 giây**.
- **Trên Xiaomi R3** (MT7620A 580MHz, 128MB RAM), 1 camera luồng phụ, 3 người xem cùng lúc: RAM tiến trình **≤ 12MB**, CPU **≤ 25%**. File chạy **≤ 3MB**, nằm vừa phần flash trống. Với 2 đầu thu, 4 camera luồng phụ đang phát cùng lúc: RAM **≤ 16MB**.
- **Thêm được nhiều đầu thu** (ở nhiều nơi hay nhiều mạng, miễn camrelay tới được). Mỗi đầu thu có nhiều kênh. Một đầu thu mất kết nối thì camera của các đầu thu khác vẫn xem bình thường.
- Có hai loại tài khoản: **admin** (quản trị) và **người xem** (chỉ xem các camera được cấp). Admin thêm, sửa, xoá đầu thu ngay trên web.
- Giao diện có **tiếng Anh và tiếng Việt**. Mặc định theo ngôn ngữ trình duyệt; không khớp thì dùng tiếng Anh. Người dùng tự đổi được, lựa chọn lưu theo tài khoản.

## Ràng buộc chung

- **Không giải mã, không mã hoá lại video.** Server chỉ đóng gói lại luồng H.264 từ đầu thu thành fMP4 cho trình duyệt phát. Đây là điều kiện để R3 chạy nổi.
- **Không làm HTTPS trong app.** Trên MIPS không có FPU, mã hoá TLS rất tốn CPU. HTTPS để reverse proxy hoặc tunnel bên ngoài lo.
- Một camera chỉ có **một kết nối** tới đầu thu, dùng chung cho mọi người xem. Không còn ai xem thì ngắt sau 30 giây.
- **Các đầu thu độc lập nhau.** Mỗi đầu thu có trạng thái và vòng kết nối lại riêng: một đầu thu treo, sai mật khẩu hay mất mạng không làm chậm hay chặn đầu thu khác. Mỗi camera có mã cố định, không đổi khi thêm hay xoá đầu thu khác, để quyền xem và đường link đã lưu không bị lệch.
- **Giới hạn số camera phát cùng lúc** chỉnh được trong cấu hình (mặc định 4 trên MIPS, 16 trên x86/ARM). Vượt giới hạn thì báo "server đang bận" thay vì để hết RAM.
- Chạy được trên 4 nền, đều build tĩnh với musl: Debian x86_64, OpenWrt MIPS (mipsel, R3), ARM 64-bit, ARM 32-bit.
- **Chỉ dùng thư viện Rust thuần.** Không dùng thư viện C (ring, aws-lc, openssl, sqlite) để build chéo sang MIPS không vướng.
- Code phải chạy được trên CPU **32-bit không có atomic 64-bit** (MIPS32): không dùng thẳng kiểu atomic 64-bit. Thư viện nào cần thì dùng bản dự phòng (portable-atomic).
- Giao diện web **nhúng sẵn trong file chạy**: HTML/CSS/JS thuần, không framework, không bước build frontend. Chuỗi chữ tách thành hai bộ từ điển en/vi. Ưu tiên màn hình điện thoại.
- Cấu hình, tài khoản và thông tin đầu thu lưu trong **một file**, ghi an toàn (ghi file tạm rồi đổi tên), quyền 600. Không dùng cơ sở dữ liệu. Trên OpenWrt, ghi ít lần để đỡ hao flash: chỉ ghi khi admin đổi cấu hình, không ghi log hay phiên đăng nhập xuống flash.
- **Không đổi cấu hình đầu thu.** Server chỉ dùng một tài khoản chỉ-xem trên đầu thu.
- Mọi thay đổi trên router phải áp dụng trực tiếp trước, người dùng kiểm tra xong mới đóng gói hay đưa vào firmware.

## Không làm

- Ghi hình, xem lại, tải đoạn ghi.
- Điều khiển PTZ, nhận cảnh báo hay chuyển động, đẩy thông báo.
- Âm thanh (luồng PCMA của đầu thu bỏ qua).
- Chuyển mã: H.265 → H.264, đổi độ phân giải, ảnh thumbnail (đều cần giải mã).
- HTTPS và tự lấy chứng chỉ trong app.
- App điện thoại riêng. Chỉ làm web, có thể "Thêm vào màn hình chính".
- Ngôn ngữ khác ngoài tiếng Anh và tiếng Việt.
- Hỗ trợ hãng camera khác ngoài Dahua. Một URL RTSP chung chạy được thì tốt, nhưng không kiểm thử.

## Thông tin đã biết về đầu thu Dahua

Đã kiểm chứng ngày 8/12/2026 trên đầu thu NVR21xx-HDS2, firmware V3.216 (2019):
- **RTSP qua HTTP** chạy được trên cổng 80, với đường dẫn `/cam/realmonitor?channel=N&subtype=M`, đăng nhập digest. Cách làm kiểu QuickTime: 2 kết nối GET và POST chung `x-sessioncookie`, lệnh RTSP mã hoá base64 gửi trên kết nối POST.
- Luồng phụ kênh 1: H.264 Baseline 320x240, 15 khung/giây, khoảng 384 kbps. SPS/PPS có trong SDP. Phiên RTSP hết hạn sau 60 giây.
- Cách này **không** làm đầu thu tự đổi luồng sang MJPG (khác với `/cgi-bin/mjpg/video.cgi`).
- Luồng chính có thể là H.265: nhiều trình duyệt không phát được.

## Tính toán cho Xiaomi R3

| Mục | Số liệu | Hệ quả |
|---|---|---|
| CPU | MT7620A, MIPS 24KEc 580MHz, 1 nhân, **không FPU** | Target `mipsel-unknown-linux-musl` (soft-float). Tránh tính toán số thực trên đường xử lý video |
| RAM | 128MB, thường còn khoảng 45MB trống khi chạy thêm VPN | Ngân sách ≤ 12MB với 1 camera, ≤ 16MB với 4 camera. Mỗi camera đang phát chỉ giữ 1 GOP gần nhất (luồng phụ khoảng 100–300KB), camera không ai xem thì không tốn RAM. Bộ đệm gửi cho mỗi người xem tối đa 512KB, vượt thì bỏ khung. Mặc định tối đa 4 camera phát cùng lúc |
| Flash | Bản NAND còn nhiều chỗ trống, các bản flash 16MB thì chật | File chạy ≤ 3MB là thoải mái. Hạn chế ghi |
| Rust | mipsel là **nền hạng 3** từ Rust 1.72: rustup không có sẵn thư viện chuẩn | Phải dùng **nightly ghim cứng ngày** + `-Z build-std=std,panic_abort`. Linker lấy từ toolchain musl-cross mipsel (soft-float), build trên Linux (GitHub Actions) |
| Atomic | MIPS32 không có atomic 64-bit | Thư viện nào cần atomic 64-bit phải có bản dự phòng (tokio có sẵn). Kiểm tra ngay từ giai đoạn 1 |
| Mã hoá | Không FPU, CPU yếu | Không làm TLS trong app. Argon2id chạy thông số nhỏ (m = 8MB, t = 2), đo thời gian đăng nhập ≤ 1,5 giây trên R3 |
| Băng thông | VPN có mã hoá (WireGuard) chỉ đạt khoảng 4 Mbps | Chuyển tiếp không mã hoá nhẹ hơn nhiều. Nhưng nếu người xem vào qua VPN chạy trên chính router thì vẫn kẹt ở 4 Mbps: đủ vài luồng phụ, không đủ luồng chính |
| Đưa ra Internet | cloudflared (Go) RSS khoảng 30MB trở lên | Không chạy cloudflared trên R3. Dùng port forward tới reverse proxy, hoặc chạy tunnel trên một máy khác trong LAN |

## Trạng thái (8/12/2026)

- Giai đoạn 1–6 đã code xong. Đã kiểm trên máy dev với đầu thu giả (`examples/fakenvr.rs`): unit test, `scripts/check_i18n.py`, `scripts/e2e_test.py` (36 mục) và chạy thật trong Chrome (MSE phát hình, desktop + mobile).
- CI GitHub Actions xanh cả 4 bản, đều liên kết tĩnh và chạy được `--version` qua qemu: x86_64 1,06MB, aarch64 0,95MB, armv7 0,93MB, mipsel (soft-float, nightly-2026-12-01 + build-std) 1,10MB. Bản mipsel lớn hơn mốc ≤ 1MB của giai đoạn 1 vì đã có đủ tính năng; vẫn dưới mốc 3MB.
- Giai đoạn 7: `install.sh` cài bằng một lệnh (tải bản đúng loại máy từ GitHub Releases, kiểm SHA-256, tạo dịch vụ systemd hoặc procd, tự khởi động cùng máy). Đã thử trong container Debian 12 (systemd) và OpenWrt 23.05 (procd): cài, kill tự chạy lại, khởi động lại tự chạy, nâng cấp giữ cấu hình, gỡ. Phần 👤 trên máy thật chưa làm.
- Chưa thử với đầu thu Dahua thật.

Quyết định thêm khi triển khai:
- **Cloudflare Tunnel có sẵn trong camrelay** (thư viện libcfd, Rust, HTTP/2 tới Cloudflare): người dùng muốn chạy được cả trên R3 mà không cần `cloudflared`. Điều này thay đổi hai ràng buộc cũ: app giờ có TLS (chỉ cho kết nối ra Cloudflare, không phục vụ HTTPS trực tiếp) và dùng `ring` (có mã C, build chéo qua cross vẫn được). Bản mipsel 2,24MB. Trên CPU không có lệnh AES ưu tiên ChaCha20. Chi phí mã hoá tính theo số người xem; `camrelay bench` đo trên máy thật. Chưa đo RAM/CPU trên R3.
- **CPU khi xem luồng chính trên R3** (v0.2.12): 3 camera luồng chính làm camrelay chiếm khoảng 90% CPU. Đã giảm: đọc RTP thẳng vào bộ đệm, ghép FU thẳng vào khung, ghi header fMP4 vào chỗ chừa sẵn, chia sẻ đoạn video không chép lại, gửi WebSocket qua socket bằng ghi vectored; build `opt-level = "s"`. Đo bản mipsel qua qemu (luồng 3,6 Mbit/s): phần nhận/đóng gói giảm khoảng 30%. Đo trên R3 thật (3 camera luồng chính H.265, tổng khoảng 7 Mbit/s): 3 người xem trong LAN 15–16% CPU → 11–12%; chỉ nhận và đóng gói 13–14% → 11%. Khoảng 90% CPU khi xem qua Cloudflare Tunnel thì không giảm: xem mục AES-GCM bên dưới.
- **AES-GCM cho tunnel** (v0.2.13): edge Cloudflare (cổng 7844) chỉ nhận TLS 1.3 với AES-GCM. Đưa ChaCha20 lên trước thì edge vẫn chọn AES-128-GCM, chỉ đưa ChaCha20 thì bị từ chối, nên phần ưu tiên ChaCha20 từ v0.2.3 chưa bao giờ có tác dụng (đã bỏ). AES-GCM của ring trên R3 chỉ khoảng 10 Mbit/s và là phần tốn CPU chính khi xem qua tunnel. Trên CPU không có lệnh AES, tunnel giờ dùng AES-128-GCM của RustCrypto (`src/softaes.rs`, cũng chạy thời gian hằng; hash, HKDF và bắt tay vẫn dùng ring), nhanh khoảng 1,5–1,8 lần. Đo trên R3 khi xem 3 luồng chính H.265 qua tunnel (upload khoảng 6,1 Mbit/s): camrelay 82–86% → 58–61% CPU, router hết bị dùng 100% CPU. Luồng chính qua tunnel vẫn nặng với R3; xem từ xa nên dùng luồng phụ.
- **AES-GCM của OpenSSL cho MIPS** (v0.2.14): R3 không có phần cứng mã hoá. Đo trên R3 theo thời gian thực, khi máy đang phát: ring 3,8 Mbit/s, RustCrypto 5–6, mbedTLS 4,7, OpenSSL 12,3. Lần đo đầu ghi OpenSSL ~34 Mbit/s là sai, vì `openssl speed` mặc định tính theo thời gian CPU của chính nó, phải thêm `-elapsed`. camrelay lấy file AES assembly MIPS và GHASH bảng 4-bit của OpenSSL 3.5.5 (`vendor/openssl`, Apache 2.0), cộng phần đếm CTR bằng C (`csrc/gcm_ctr.c`), build không PIC giống OpenSSL; GCM ghép ở `src/softaes.rs`, kiểm bằng test vector NIST và đối chiếu từng byte với ring (chạy cả trên mipsel qua qemu). Code này không chạy thời gian hằng, giống OpenSSL trên các chip này. Chỉ MIPS dùng nó; các nền khác quay về ring, vì ring đã có assembly cho x86, ARMv7 (NEON) và AArch64 (RustCrypto ở v0.2.13 có lẽ còn chậm hơn ring trên ARMv7). Đo khi xem 3 luồng chính qua tunnel (upload khoảng 6,3 Mbit/s): v0.2.13 62% CPU → v0.2.14 36%.
- H.265: chuyển thẳng cho trình duyệt (vẫn không giải mã, không chuyển mã). Chỉ máy có bộ giải mã H.265 xem được; máy khác hiện thông báo chuyển sang luồng phụ. Luồng có B-frame chưa hỗ trợ (camera IP thường không dùng).
- Điện thoại có nút "Thêm vào màn hình chính" (manifest + hướng dẫn theo từng loại máy).
- Sai mật khẩu đầu thu: phía server chỉ thử một lần rồi đánh dấu "sai tài khoản", không tự thử lại cho tới khi admin lưu lại đầu thu hoặc "Thử kết nối" thành công (giai đoạn 2 cho thử lại có giãn cách, giai đoạn 5 đòi chỉ thử một lần — áp dụng: lệnh `record` thử lại, server thì không).
- Chỉ một lần băm Argon2 chạy cùng lúc (8MB mỗi lần) để đăng nhập dồn dập không đẩy RAM vượt ngân sách.
- Trạng thái "trực tuyến" của đầu thu kiểm bằng kết nối TCP mỗi 30 giây (không đăng nhập), để không tính là lần đăng nhập sai.

## Các giai đoạn

### 1. Khung dự án và build cho R3 ngay từ đầu

**Việc làm**
- Tạo dự án Rust. Build release tối ưu kích thước: `opt-level = "s"` (ban đầu `"z"`, đổi ở v0.2.12 vì tốn CPU), LTO, 1 codegen unit, `panic = "abort"`, strip symbol.
- Ghim phiên bản Rust stable và nightly (cho mipsel) trong repo.
- GitHub Actions build 4 bản: `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`, `armv7-unknown-linux-musleabihf`, `mipsel-unknown-linux-musl`. Riêng mipsel dùng nightly + build-std + linker musl-cross. File build xong đính vào artifact.
- Chương trình lúc này chỉ in phiên bản, kiến trúc, và chạy thử một tác vụ async nhỏ với tokio.

**Cách kiểm tra**
- CI xanh cả 4 bản. `file` báo đúng kiến trúc, liên kết tĩnh. Bản mipsel ≤ 1MB.
- 👤 Chép bản mipsel lên R3 chạy được, in đúng phiên bản (xác nhận build-std, soft-float và atomic không lỗi).

### 2. Lõi nhận luồng (chạy bằng dòng lệnh)

**Việc làm**
- RTSP client hỗ trợ cả **RTSP trực tiếp** (cổng 554, kênh xen kẽ trên TCP) lẫn **RTSP qua HTTP**. Có đăng nhập digest. Tự gửi lệnh giữ phiên trước khi hết hạn. Mất kết nối thì tự kết nối lại, chờ lâu dần 1 → 2 → 4 … tối đa 30 giây.
- Tách gói RTP H.264 (gói đơn, FU-A, STAP-A) thành khung, lấy SPS/PPS từ SDP và từ luồng.
- Đóng gói **fMP4**: một đoạn khởi tạo, sau đó mỗi khung một đoạn nhỏ.
- Lệnh thử: chạy với URL và tài khoản, ghi ra file `.mp4` trong N giây.

**Cách kiểm tra**
- Ghi 30 giây từ đầu thu thật qua cổng 80: `ffprobe` báo h264 320x240, khoảng 450 khung. File mở được trong trình duyệt.
- Rút mạng 10 giây rồi cắm lại: log báo kết nối lại, file tiếp tục có hình.
- Sai mật khẩu: báo rõ "sai tài khoản", mỗi lần thử lại cách nhau tối đa 30 giây.
- 👤 Chạy lệnh thử trên R3 trong 10 phút: RAM ≤ 6MB, CPU ≤ 10%.

### 3. Phát lên trình duyệt (chưa có đăng nhập, chỉ nghe localhost)

**Việc làm**
- HTTP server nhẹ, tokio chạy một luồng, có WebSocket.
- "Trạm phát" cho từng camera: một kết nối tới đầu thu chia cho nhiều người xem. Người mới vào bắt đầu từ keyframe gần nhất, có giữ sẵn GOP gần nhất để hình lên ngay. Người xem mạng chậm thì bỏ khung riêng cho người đó, theo giới hạn bộ đệm trong bảng R3. Không còn ai xem thì ngắt kết nối tới đầu thu sau 30 giây.
- Trang xem đơn giản: nhận fMP4 qua WebSocket, phát bằng Media Source Extensions (iPhone iOS 17.1 trở lên dùng `ManagedMediaSource`). Video bám sát thời gian thực: trễ quá 2 giây thì tự nhảy tới cuối.

**Cách kiểm tra**
- Chrome máy tính, Chrome Android, Safari iPhone (iOS 17.1 trở lên): có hình trong 3 giây, trễ ≤ 2 giây (đặt đồng hồ trước camera để so).
- Mở 3 tab: log đầu thu chỉ có **một** lần đăng nhập của server. Đóng hết tab: khoảng 30 giây sau, server ngắt kết nối tới đầu thu.

### 4. Tài khoản, đăng nhập và đa ngôn ngữ

**Việc làm**
- Lần chạy đầu chưa có tài khoản: trang web bắt tạo admin đầu tiên. Trang này chỉ mở được từ mạng nội bộ.
- Hai vai trò: **admin** (xem mọi camera, vào trang quản trị) và **người xem** (chỉ xem camera được cấp).
- Mật khẩu băm Argon2id, thông số theo bảng R3.
- Phiên đăng nhập giữ trong RAM, cookie HttpOnly, SameSite=Strict, Secure khi đứng sau HTTPS. Server khởi động lại thì mọi người đăng nhập lại; chấp nhận để khỏi ghi flash.
- Chống dò mật khẩu: sai 5 lần thì khoá IP đó 15 phút. IP thật lấy từ header của proxy, chỉ tin header từ proxy đã khai báo. Log đăng nhập giữ 200 dòng gần nhất trong RAM.
- Mọi đường dẫn xem hình và WebSocket đều kiểm tra phiên và quyền xem camera đó.
- Đa ngôn ngữ: hai bộ từ điển en/vi nhúng sẵn. Chọn theo `Accept-Language`, không khớp thì tiếng Anh. Có nút đổi ngôn ngữ, lựa chọn lưu theo tài khoản. Thông báo lỗi trả từ server dùng mã lỗi, trình duyệt tự dịch.

**Cách kiểm tra**
- Chưa đăng nhập: mở thẳng đường dẫn luồng hay WebSocket bị từ chối (401). Người xem mở camera không được cấp bị từ chối (403), không vào được trang quản trị.
- Sai mật khẩu 5 lần: lần thứ 6 bị khoá dù nhập đúng.
- Trình duyệt đặt tiếng Việt thì giao diện tiếng Việt, đặt tiếng Pháp thì tiếng Anh. Không còn chuỗi chữ nào bị viết cứng ngoài từ điển (kiểm bằng script so khoá hai bộ từ điển).
- 👤 Trên R3: đăng nhập mất ≤ 1,5 giây.

### 5. Trang quản trị

**Việc làm**
- **Danh sách đầu thu:** thêm bao nhiêu đầu thu cũng được. Mỗi đầu thu có tên, địa chỉ, cổng, tài khoản, mật khẩu, cách kết nối (RTSP trực tiếp hay qua HTTP), và công tắc bật/tắt tạm thời. Mỗi dòng hiện trạng thái: trực tuyến, sai tài khoản, không tới được, đang tắt.
- Nút **"Thử kết nối"** cho từng đầu thu: báo đăng nhập được hay không, và liệt kê các kênh trả về hình kèm codec và độ phân giải (dùng lệnh DESCRIBE từng kênh, không đổi gì trên đầu thu).
- Xoá một đầu thu thì xoá luôn camera của nó và các quyền xem liên quan, có hỏi xác nhận.
- **Camera:** chọn kênh nào của từng đầu thu hiện trên web, đặt tên hiển thị, chọn luồng phụ hay luồng chính, sắp xếp thứ tự. Kênh H.265 thì cảnh báo "có thể không xem được trên một số máy".
- **Người dùng:** thêm, sửa, xoá, đổi mật khẩu, đổi vai trò, đăng xuất mọi phiên. Cấp quyền xem theo **từng camera** hoặc **cả một đầu thu** (cấp cả đầu thu thì kênh mới thêm sau cũng tự được xem).
- **Trạng thái:** từng đầu thu và camera đang kết nối hay không, bao nhiêu người xem, số camera đang phát trên giới hạn, RAM đang dùng, log đăng nhập.
- Mật khẩu đầu thu không bao giờ gửi ngược về trình duyệt. Ô mật khẩu để trống nghĩa là giữ mật khẩu cũ.
- Thay đổi áp dụng ngay, không phải khởi động lại.

**Cách kiểm tra**
- Thêm đầu thu thử nghiệm bằng cách RTSP qua HTTP: "Thử kết nối" liệt kê được kênh 1 là H.264 320x240.
- Thêm đầu thu thứ hai (một đầu thu thật khác, hoặc một địa chỉ không tồn tại): đầu thu này báo "không tới được", camera của đầu thu thứ nhất vẫn xem bình thường, không bị khựng.
- Người xem được cấp cả đầu thu 1: thấy mọi kênh của đầu thu 1, không thấy camera nào của đầu thu 2.
- Mở 5 camera khi giới hạn là 4: camera thứ 5 báo "server đang bận", 4 camera kia vẫn chạy.
- Nhập sai mật khẩu đầu thu: báo "sai tài khoản", chỉ thử đúng một lần (không làm đầu thu khoá user).
- Xoá một người dùng: phiên đang mở của người đó bị đá ra ngay.

### 6. Giao diện xem trên điện thoại

**Việc làm**
- Trang chính dạng lưới camera, **nhóm theo đầu thu** (mỗi nhóm có tên đầu thu, thu gọn được). Có bộ lọc chọn đầu thu khi có nhiều đầu thu. Bấm vào một camera thì xem toàn màn hình, xoay ngang được.
- Lưới chỉ phát các camera đang hiện trên màn hình. Cuộn khỏi màn hình thì dừng, để không vượt giới hạn camera phát cùng lúc.
- Trạng thái "đang kết nối", "mất kết nối – đang thử lại", "máy này không phát được camera này".
- File manifest và biểu tượng để "Thêm vào màn hình chính".
- Khoá màn hình hay chuyển app thì ngắt luồng, quay lại thì tự kết nối lại.
- iPhone dưới iOS 17.1: hiện thông báo cần cập nhật iOS.

**Cách kiểm tra**
- Android và iPhone qua 4G (sau giai đoạn 8, hoặc tạm qua VPN): lưới 4 camera luồng phụ chạy mượt.
- Khoá màn hình 1 phút rồi mở lại: có hình trong 3 giây.

### 7. Đóng gói và 👤 chạy thử trên máy thật

**Việc làm**
- **Debian:** file service systemd, user riêng, có các giới hạn quyền của systemd, cấu hình ở `/etc/camrelay/`.
- **OpenWrt:** script procd tự chạy lại khi bị tắt. Cấu hình ở `/etc/camrelay/`, khai báo trong `/etc/sysupgrade.conf` để giữ lại khi nâng cấp firmware.
- Tham số dòng lệnh: địa chỉ nghe (mặc định `127.0.0.1:8080`), đường dẫn file cấu hình, danh sách IP proxy được tin.
- README tiếng Anh và tiếng Việt: cài đặt cho từng nền, số đo RAM và CPU thật.
- 👤 Chạy trên máy chủ Debian bằng systemd. Trên R3 thì chạy tay trước, ổn rồi mới cài script khởi động hoặc đưa vào firmware.

**Cách kiểm tra**
- Debian: giết tiến trình thì systemd tự chạy lại.
- 👤 R3: 3 người xem luồng phụ trong 1 giờ. RAM ≤ 12MB với 1 camera, ≤ 16MB với 4 camera từ 2 đầu thu, và không tăng dần, CPU ≤ 25%, không rớt hình. Các dịch vụ khác trên router (VPN…) vẫn chạy bình thường.

### 8. 👤 Người làm: đưa ra Internet

**Việc làm**
- Chọn một cách:
  - **Cloudflare Tunnel** chạy trên máy chủ Debian, trỏ vào camrelay (chạy trên chính máy đó hoặc trên router).
  - **Port forward** trên modem tới reverse proxy có HTTPS. Không forward thẳng vào camrelay, vì app không có HTTPS.
- Khai báo IP proxy được tin cho camrelay.
- Không bao giờ chuyển cổng thẳng vào đầu thu.

**Cách kiểm tra**
- Từ điện thoại dùng 4G: mở link HTTPS, đăng nhập, xem được.
- Quét cổng IP nhà từ bên ngoài: chỉ thấy cổng đã định (hoặc không cổng nào nếu dùng Tunnel).

## Rủi ro / câu hỏi còn mở

- **mipsel là nền Rust hạng 3**: một bản nightly mới có thể không build được. Cách xử lý: ghim ngày nightly, chỉ nâng khi CI xanh. Nếu tắc hẳn thì R3 chỉ làm proxy, camrelay chạy trên máy ARM hoặc x86.
- Một thư viện phụ thuộc có thể dùng atomic 64-bit hoặc mã C. Kiểm ngay từ giai đoạn 1 nhờ CI mipsel; gặp thì thay thư viện.
- **iPhone dưới iOS 17.1** không phát được fMP4 qua MSE. Muốn hỗ trợ phải thêm HLS (trễ 2–6 giây), để ngoài phạm vi cho tới khi biết có máy như vậy.
- **Luồng chính H.265** không phát được trên nhiều trình duyệt. Mặc định dùng luồng phụ H.264.
- camrelay phải tới được từng đầu thu bằng địa chỉ IP. Đầu thu ở nơi khác thì cần VPN giữa hai nơi (site-to-site), và hai nơi **không được trùng dải IP**. Nếu trùng thì mỗi nơi chạy một camrelay riêng. Kết nối giữa các nơi để ngoài phạm vi app.
- Đầu thu ở xa qua VPN chậm thì luồng chính dễ giật. Mặc định dùng luồng phụ.
- Chưa chốt cách đưa ra Internet (giai đoạn 8) và tên miền.
- Đầu thu firmware cũ vẫn còn lỗ hổng. camrelay chỉ giảm rủi ro nhờ giữ đầu thu không ra Internet. Thay đầu thu mới vẫn là hướng lâu dài.
