# mouse-key-cross (v0.2.0)

Phần mềm chia sẻ **chuột, bàn phím, loa phát (WASAPI Audio), clipboard (chữ/ảnh) và gửi file nhanh** giữa 2 máy tính Windows qua Wi-Fi/LAN với độ trễ cực thấp (~1–3 ms), viết hoàn toàn bằng **Rust**, giao diện **Minimalist** nhẹ tối đa.

*(English guide below)*

---

## Tính năng nổi bật (v0.2.0)
- **Giao diện Minimalist gọn nhẹ**: Hỗ trợ đầy đủ cả **chuột và bàn phím** (`1`–`4` chuyển tab, `Tab`/`Enter`, `Arrow` chỉnh màn hình, `Esc` thu gọn khay hệ thống), chuyển nhanh ngôn ngữ **Tiếng Việt / English**.
- **Khởi động cùng Windows & System Tray thông minh**: Bật/tắt ngay trong UI. Khi khởi động cùng Windows, tự động tìm ghép cặp tối đa **60 giây**; nếu không ghép cặp được sẽ **dừng tìm kiếm (0% CPU/mạng)** và thu gọn xuống **khay hệ thống** (bấm vào icon taskbar để mở lại hoặc ghép cặp khi đủ điều kiện). Khi chưa ghép cặp, chuột/bàn phím máy nào hoạt động độc lập trên máy đó.
- **Chọn thiết bị dùng chung & Loa phát qua Wi-Fi**: Hiển thị toàn bộ chuột, bàn phím và loa phát của **cả 2 laptop**. Tích chọn riêng từng chuột/bàn phím muốn dùng chung (thiết bị không chọn chỉ điều khiển máy của nó); chọn loa phát để truyền âm thanh trực tiếp qua Wi-Fi (WASAPI Loopback → UDP).
- **Kéo thả sắp xếp đa màn hình (Multi-Monitor Canvas)**: Hỗ trợ nhiều màn hình trên mỗi laptop; kéo thả bằng chuột hoặc dịch chuyển bằng phím mũi tên với tự động bắt dính cạnh (magnetic snap).
- **Clipboard 2 chiều (Chữ & Ảnh) + Gửi file nhanh**: `Ctrl+C` chữ/ảnh (kể cả ảnh chụp màn hình) trên máy A và `Ctrl+V` ngay trên máy B (và ngược lại). Kéo thả file vào cửa sổ hoặc chọn file để gửi nhanh, tự động lưu vào `Downloads\MouseKeyCross` (kèm nút mở thư mục). Chạy trên kênh TCP riêng biệt nên **không làm tăng độ trễ chuột/phím**.
- **An toàn tuyệt đối (4 lớp bảo vệ)**: Tự thu hồi chuột/phím tức thì khi máy kia tắt đột ngột hoặc mất Wi-Fi quá 1.2s; phím tắt giải cứu khẩn cấp `Ctrl+Alt+F12`, `Ctrl+Alt+Backspace`, hoặc `Pause`.

---

## Hướng dẫn cài đặt & sử dụng (Tiếng Việt)

### Bước 1: Tải về trên cả 2 máy (Lap A & Lap B)
Tải ZIP repo này (hoặc `git clone`) về cả 2 máy tính Windows cùng kết nối 1 mạng Wi-Fi/LAN. Bạn **không cần cài Rust hay bất kỳ runtime nào**, chỉ cần file `mouse-key-cross.exe` có sẵn.

### Bước 2: Mở Windows Firewall (chỉ làm 1 lần duy nhất)
Trên **cả 2 máy**, chuột phải vào file `allow-firewall.bat` → chọn **Run as administrator** (mở cổng UDP `24800–24801`, TCP `24802`, UDP `24803`).

### Bước 3: Mở phần mềm và ghép cặp
1. Double-click `mouse-key-cross.exe` trên **cả 2 máy** để mở giao diện Minimalist (không còn cửa sổ đen CMD).
2. Bấm **Tìm kiếm & ghép cặp** trên cả 2 máy (hoặc nhập thẳng IP máy kia nếu router chặn broadcast).
3. Sau khi trạng thái chuyển sang **ĐÃ GHÉP CẶP**, bạn có thể:
   - Vào tab **2. Màn hình**: kéo thả vị trí các màn hình của 2 máy cho đúng thực tế trên bàn.
   - Vào tab **3. Thiết bị**: chọn chuột/bàn phím muốn dùng chung và chọn loa phát âm thanh.
   - Vào tab **4. Clipboard & File**: bật đồng bộ `Ctrl+C`/`Ctrl+V` 2 chiều, kéo thả file để gửi nhanh.
   - Ở tab **1. Tổng quan**: bật **Khởi động cùng Windows** nếu muốn tự chạy mỗi khi mở máy.

*(Mẹo: Nếu muốn điều khiển cửa sổ chạy quyền Administrator như Task Manager ở máy kia, hãy chạy `mouse-key-cross.exe` bằng **Run as administrator**. Chế độ dòng lệnh cũ `mouse-key-cross.exe host` / `client` vẫn được giữ nguyên tương thích.)*

---

## Quick Start (English)

1. Download this repository on both Windows PCs connected to the same Wi-Fi/LAN (no Rust or runtime installation needed — `mouse-key-cross.exe` is included).
2. Right-click `allow-firewall.bat` → **Run as administrator** once on both PCs (opens UDP `24800–24801`, TCP `24802`, UDP `24803`).
3. Launch `mouse-key-cross.exe` on both PCs and click **Search & Pair** (or enter the peer's IP directly).
4. Use the Minimalist UI tabs (mouse or keys `1`–`4`, `Tab`, `Arrows`, `Esc` to minimize to tray):
   - **1. Overview**: Pair/disconnect, view live UDP latency (`p50/p95/p99 ms`), toggle **Start with Windows** (60s boot search timeout → auto-stops & minimizes to tray).
   - **2. Displays**: Drag-and-drop multi-monitor layout with magnetic edge snapping.
   - **3. Devices**: Select individual physical mice/keyboards to share across both PCs, and pick speakers for low-latency WASAPI Wi-Fi audio streaming.
   - **4. Clipboard & File**: Two-way text & image `Ctrl+C`/`Ctrl+V` sync, plus drag-and-drop quick file transfer (auto-saved to `Downloads\MouseKeyCross`).
5. **Emergency Reclaim Hotkeys**: `Ctrl+Alt+F12`, `Ctrl+Alt+Backspace`, or `Pause` (plus 1.2s automatic disconnect watchdog).

---

## Build from Source (Developers)

Requires [Rust](https://rustup.rs/) (`stable-x86_64-pc-windows-gnu` or `stable-x86_64-pc-windows-msvc`):

```powershell
cargo test
cargo build --release
```

Output binary: `target/release/mouse-key-cross.exe`
