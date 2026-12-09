# mouse-key-cross

Phần mềm chia sẻ **chuột và bàn phím** giữa 2 máy tính Windows qua mạng Wi-Fi/LAN với độ trễ cực thấp (~1–3 ms), viết bằng Rust. Chỉ gồm **1 file `.exe` duy nhất (~433 KB)**, không cần cài đặt thêm bất kỳ thư viện hay runtime nào.

Ultra-low-latency **mouse and keyboard sharing** between two Windows PCs over Wi-Fi/LAN (~1–3 ms), written in Rust. Ships as a **single standalone `.exe` (~433 KB)** with zero external runtime dependencies.

---

## Tính năng chính / Key Features

- **Độ trễ siêu thấp / Ultra-low latency**: Giao thức nhị phân cố định 16-byte qua UDP (zero-allocation), kết hợp Win32 Low-Level Hooks (`WH_MOUSE_LL`, `WH_KEYBOARD_LL`) và `SendInput`.
- **Không rớt phím, không kẹt phím / No dropped or stuck keys**: Di chuyển chuột truyền trực tiếp không nghẽn; click chuột, cuộn trang và phím bấm có cơ chế ACK tự gửi lại mỗi 12ms.
- **Tự tìm máy trong LAN / Auto-discovery**: Tự động quét đúng card Wi-Fi/LAN (bỏ qua card VPN như Cloudflare WARP, Tailscale, v.v.).
- **An toàn tuyệt đối / Multi-layer Failsafe**:
  - Tự động trả lại chuột & bàn phím cho máy chính ngay lập tức (hoặc tối đa 1.2 giây) nếu máy phụ tắt đột ngột, đóng cửa sổ CMD, hoặc mất Wi-Fi.
  - Phím tắt giải cứu khẩn cấp bất kỳ lúc nào: `Ctrl + Alt + F12`, `Ctrl + Alt + Backspace`, `Pause`, hoặc `ScrollLock`.
- **Đo độ trễ thực tế / Live RTT Telemetry**: Hiển thị `p50`, `p95`, `p99` ms theo thời gian thực.

---

## Hướng dẫn cài đặt & sử dụng (Tiếng Việt)

> **Quy ước gọi tên:**
> - **Máy A (Host)**: Máy đang cắm chuột & bàn phím.
> - **Máy B (Client)**: Máy nhận điều khiển từ Máy A.
> - Cả 2 máy phải kết nối **cùng một mạng Wi-Fi hoặc LAN**.

### Bước 1: Tải mã nguồn / file chạy về cả 2 máy
- Tải toàn bộ thư mục repo này về **cả Máy A và Máy B** (bấm nút **Code → Download ZIP** trên GitHub rồi giải nén, hoặc dùng `git clone https://github.com/dav1dvu/mouse-key-cross.git`).
- File chạy sẵn `mouse-key-cross.exe` và các file `.bat` đã nằm sẵn ở thư mục gốc.

### Bước 2: Mở Windows Firewall (Chỉ cần làm 1 lần)
Nếu Wi-Fi của bạn đang ở chế độ **Public** hoặc Windows Firewall chặn kết nối LAN:
1. Trên **cả Máy A và Máy B**, chuột phải vào file **`allow-firewall.bat`**.
2. Chọn **Run as administrator** → nhấn **Yes**.
3. Thấy thông báo `[OK] Da mo thanh cong UDP 24800-24801` là xong.

### Bước 3: Khởi động Máy B (Máy nhận điều khiển)
1. Trên **Máy B**, mở (double-click) file **`start-lap-b-client.bat`**.
2. Nếu Windows Defender SmartScreen hoặc Firewall hỏi, chọn **More info → Run anyway** / **Allow access**.
3. Cửa sổ sẽ hiển thị địa chỉ IP Wi-Fi của Máy B (ví dụ: `192.168.0.105`) và trạng thái sẵn sàng nhận điều khiển.

### Bước 4: Khởi động Máy A (Máy cắm chuột & bàn phím)
1. Trên **Máy A**, mở (double-click) file **`start-lap-a-host.bat`**.
2. Chờ 1–2 giây để Máy A tự tìm thấy Máy B qua Wi-Fi (`Da tim thay Lap B tai...`).
3. **Cách dùng:**
   - Kéo chuột chạm **mép phải** màn hình Máy A → chuột & bàn phím tự động chuyển sang Máy B.
   - Kéo chuột chạm **mép trái** màn hình Máy B → chuột & bàn phím quay trở lại Máy A.

### Tuỳ chỉnh nâng cao (tuỳ chọn)
Mở Terminal / CMD tại thư mục chứa `mouse-key-cross.exe` nếu muốn đổi vị trí đặt máy hoặc nhập IP trực tiếp:

```powershell
# Máy B đặt bên TRÁI Máy A (mặc định là right)
mouse-key-cross.exe host --edge left

# Các hướng mép hỗ trợ: right | left | top | bottom
mouse-key-cross.exe host --edge top

# Kết nối thẳng bằng IP của Máy B (dùng khi router Wi-Fi chặn broadcast)
mouse-key-cross.exe host --peer 192.168.0.105
```

### Phím tắt khẩn cấp & Khắc phục sự cố
- **Thu hồi chuột/phím về Máy A ngay lập tức**: Nhấn **`Ctrl + Alt + F12`**, **`Ctrl + Alt + Backspace`**, **`Pause`**, hoặc **`ScrollLock`**.
- **Không tự tìm thấy Máy B**:
  1. Đảm bảo đã chạy `allow-firewall.bat` bằng quyền Administrator trên cả 2 máy.
  2. Thử kết nối trực tiếp bằng IP hiển thị trên cửa sổ Máy B: `mouse-key-cross.exe host --peer <IP_MAY_B>`.
- **Không bấm được vào Task Manager / cửa sổ Admin trên Máy B**: Hãy chuột phải vào `start-lap-b-client.bat` → **Run as administrator** trên Máy B để Windows cho phép `SendInput` điều khiển các cửa sổ có quyền Admin.

---

## Setup & Usage Guide (English)

> **Terminology:**
> - **PC A (Host)**: The computer with the physical mouse & keyboard attached.
> - **PC B (Client)**: The computer you want to control remotely.
> - Both PCs must be on the **same Wi-Fi or LAN network**.

### Step 1: Download to both PCs
- Download this repository on **both PC A and PC B** (**Code → Download ZIP** and extract, or `git clone https://github.com/dav1dvu/mouse-key-cross.git`).
- The prebuilt `mouse-key-cross.exe` and `.bat` launcher scripts are included in the root directory.

### Step 2: Allow Windows Firewall (One-time setup)
1. On **both PC A and PC B**, right-click **`allow-firewall.bat`** → **Run as administrator**.
2. This opens UDP ports `24800–24801` for both Private and Public Wi-Fi profiles.

### Step 3: Start PC B (Client)
1. On **PC B**, double-click **`start-lap-b-client.bat`** (or run `mouse-key-cross.exe client`).
2. Note the local Wi-Fi IP printed in the console (e.g., `192.168.0.105`) in case you need direct IP connection.

### Step 4: Start PC A (Host)
1. On **PC A**, double-click **`start-lap-a-host.bat`** (or run `mouse-key-cross.exe host`).
2. PC A automatically discovers PC B on your Wi-Fi/LAN.
3. Move your cursor to the **right edge** of PC A to switch to PC B; move to the **left edge** of PC B to return to PC A.

### Advanced Options & Hotkeys
```powershell
# Place PC B on the LEFT / TOP / BOTTOM of PC A
mouse-key-cross.exe host --edge left

# Connect directly by IP (if your router blocks UDP broadcast)
mouse-key-cross.exe host --peer 192.168.0.105
```

- **Emergency Return Hotkeys (on PC A)**: `Ctrl + Alt + F12`, `Ctrl + Alt + Backspace`, `Pause`, or `ScrollLock`.
- **Auto-Recovery**: If PC B disconnects, closes its console, or loses Wi-Fi, PC A automatically reclaims mouse & keyboard control within **1.2 seconds** (or instantaneously on socket reset).
- **Controlling elevated (Admin) windows on PC B**: Run `start-lap-b-client.bat` as **Administrator** on PC B.

---

## Build from Source (Developers)

Requires [Rust](https://rustup.rs/) (`stable-x86_64-pc-windows-msvc` or `stable-x86_64-pc-windows-gnu`):

```powershell
cargo test
cargo build --release
```

Output binary: `target/release/mouse-key-cross.exe`
