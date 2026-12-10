use crate::config::Language;

/// Bilingual (Vietnamese / English) UI string table.
/// Strictly avoids emojis and clichés per the Minimalist UI guidelines.
pub struct Strings {
    pub lang: Language,
}

impl Strings {
    pub fn new(lang: Language) -> Self {
        Self { lang }
    }

    pub fn app_subtitle(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Chia sẻ chuột, bàn phím, âm thanh & dữ liệu độ trễ thấp",
            Language::En => "Ultra-low-latency mouse, keyboard, audio & clipboard sharing",
        }
    }

    pub fn tab_overview(&self) -> &'static str {
        match self.lang {
            Language::Vi => "1. Tổng quan",
            Language::En => "1. Overview",
        }
    }

    pub fn tab_displays(&self) -> &'static str {
        match self.lang {
            Language::Vi => "2. Màn hình",
            Language::En => "2. Displays",
        }
    }

    pub fn tab_devices(&self) -> &'static str {
        match self.lang {
            Language::Vi => "3. Thiết bị",
            Language::En => "3. Devices",
        }
    }

    pub fn tab_transfer(&self) -> &'static str {
        match self.lang {
            Language::Vi => "4. Clipboard & File",
            Language::En => "4. Clipboard & File",
        }
    }

    pub fn status_connected(&self) -> &'static str {
        match self.lang {
            Language::Vi => "ĐÃ GHÉP CẶP",
            Language::En => "CONNECTED",
        }
    }

    pub fn status_searching(&self) -> &'static str {
        match self.lang {
            Language::Vi => "ĐANG TÌM KIẾM",
            Language::En => "SEARCHING",
        }
    }

    pub fn status_idle(&self) -> &'static str {
        match self.lang {
            Language::Vi => "CHƯA GHÉP CẶP",
            Language::En => "STANDBY",
        }
    }

    pub fn btn_pair_now(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Tìm kiếm & ghép cặp",
            Language::En => "Search & Pair",
        }
    }

    pub fn btn_stop_search(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Dừng tìm kiếm",
            Language::En => "Stop Searching",
        }
    }

    pub fn btn_disconnect(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Ngắt kết nối",
            Language::En => "Disconnect",
        }
    }

    pub fn btn_minimize_tray(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Thu gọn khay hệ thống",
            Language::En => "Minimize to Tray",
        }
    }

    pub fn section_connection(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Kết nối mạng LAN / Wi-Fi",
            Language::En => "LAN / Wi-Fi Connection",
        }
    }

    pub fn label_this_pc(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Máy này",
            Language::En => "This PC",
        }
    }

    pub fn label_peer_pc(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Máy ghép cặp",
            Language::En => "Paired PC",
        }
    }

    pub fn label_manual_ip(&self) -> &'static str {
        match self.lang {
            Language::Vi => "IP trực tiếp (tùy chọn):",
            Language::En => "Direct IP (optional):",
        }
    }

    pub fn label_latency(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Độ trễ UDP (RTT):",
            Language::En => "UDP Latency (RTT):",
        }
    }

    pub fn section_startup(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Khởi động & An toàn",
            Language::En => "Startup & Failsafe",
        }
    }

    pub fn toggle_autostart(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Khởi động cùng Windows",
            Language::En => "Start with Windows",
        }
    }

    pub fn autostart_hint(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Tự động tìm kiếm trong 60 giây. Nếu không ghép cặp được sẽ dừng tìm và thu gọn xuống khay hệ thống; chuột/bàn phím máy nào dùng riêng máy đó.",
            Language::En => "Auto-searches for 60s on boot. If no peer is found, stops searching and minimizes to tray; each laptop keeps its own mouse and keyboard.",
        }
    }

    pub fn rescue_hint(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Phím tắt thu hồi khẩn cấp: Ctrl+Alt+F12, Ctrl+Alt+Backspace hoặc Pause. Tự động thu hồi sau 1.2s nếu mất kết nối.",
            Language::En => "Emergency reclaim hotkeys: Ctrl+Alt+F12, Ctrl+Alt+Backspace, or Pause. Auto-reclaims within 1.2s on disconnect.",
        }
    }

    pub fn role_badge_a(&self) -> &'static str {
        match self.lang {
            Language::Vi => "MÁY A",
            Language::En => "PC A",
        }
    }

    pub fn role_badge_b(&self) -> &'static str {
        match self.lang {
            Language::Vi => "MÁY B",
            Language::En => "PC B",
        }
    }

    pub fn displays_title(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Sắp xếp vị trí màn hình (Kéo thả Máy B hoặc dùng phím mũi tên)",
            Language::En => "Display Arrangement (Drag PC B or use Arrow keys)",
        }
    }

    pub fn displays_hint(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Cả 2 máy đều hiển thị cùng một sơ đồ Máy A / Máy B. Kéo cụm màn hình Máy B đặt sát cạnh Máy A — bố cục được đồng bộ & tự động lưu cho lần mở sau.",
            Language::En => "Both PCs show the exact same PC A / PC B map. Drag PC B's display cluster next to PC A — layout is synced and auto-saved across restarts.",
        }
    }

    pub fn preset_right(&self) -> &'static str {
        match self.lang {
            Language::Vi => "B bên phải A",
            Language::En => "B Right of A",
        }
    }

    pub fn preset_left(&self) -> &'static str {
        match self.lang {
            Language::Vi => "B bên trái A",
            Language::En => "B Left of A",
        }
    }

    pub fn preset_top(&self) -> &'static str {
        match self.lang {
            Language::Vi => "B phía trên A",
            Language::En => "B Above A",
        }
    }

    pub fn preset_bottom(&self) -> &'static str {
        match self.lang {
            Language::Vi => "B phía dưới A",
            Language::En => "B Below A",
        }
    }

    pub fn devices_need_pair(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Hãy ghép cặp 2 laptop để xem và chọn thiết bị dùng chung giữa cả 2 máy. Hiện đang hiển thị thiết bị của máy này.",
            Language::En => "Pair both laptops to view and route shared devices across both machines. Currently showing local devices only.",
        }
    }

    pub fn section_mice(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Chuột (Chọn để dùng chung 2 máy)",
            Language::En => "Mice (Check to share across both PCs)",
        }
    }

    pub fn section_keyboards(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Bàn phím (Chọn để dùng chung 2 máy)",
            Language::En => "Keyboards (Check to share across both PCs)",
        }
    }

    pub fn section_speakers(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Loa phát (Chọn loa phát âm thanh qua Wi-Fi)",
            Language::En => "Audio Output (Select speaker / stream over Wi-Fi)",
        }
    }

    pub fn audio_local_only(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Phát loa cục bộ (Không truyền âm thanh qua mạng)",
            Language::En => "Local speakers only (No network audio stream)",
        }
    }

    pub fn btn_refresh_devices(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Quét lại thiết bị",
            Language::En => "Refresh Devices",
        }
    }

    pub fn section_clipboard(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Đồng bộ Clipboard 2 chiều (Ctrl+C chữ & ảnh)",
            Language::En => "Two-way Clipboard Sync (Ctrl+C text & images)",
        }
    }

    pub fn toggle_clipboard(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Bật đồng bộ Clipboard tự động",
            Language::En => "Enable automatic Clipboard sync",
        }
    }

    pub fn section_file_transfer(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Gửi file nhanh giữa 2 máy",
            Language::En => "Quick File Transfer",
        }
    }

    pub fn btn_send_files(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Chọn file để gửi...",
            Language::En => "Select Files to Send...",
        }
    }

    pub fn btn_open_downloads(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Mở thư mục nhận file",
            Language::En => "Open Received Folder",
        }
    }

    pub fn drop_zone_hint(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Kéo thả file vào cửa sổ này hoặc bấm nút trên để gửi ngay sang máy kia.",
            Language::En => "Drag and drop files onto this window or click above to send immediately.",
        }
    }

    pub fn label_save_folder(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Thư mục tự động lưu:",
            Language::En => "Auto-save folder:",
        }
    }

    pub fn nav_hint(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Phím tắt UI: [1-4] Chuyển tab  |  [Tab] Di chuyển  |  [Esc] Thu gọn khay hệ thống",
            Language::En => "UI Keys: [1-4] Switch tabs  |  [Tab] Focus  |  [Esc] Minimize to tray",
        }
    }
}
