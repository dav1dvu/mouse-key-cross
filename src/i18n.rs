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
            Language::Vi => "Chia se chuot, ban phim, am thanh & du lieu do tre thap",
            Language::En => "Ultra-low-latency mouse, keyboard, audio & clipboard sharing",
        }
    }

    pub fn tab_overview(&self) -> &'static str {
        match self.lang {
            Language::Vi => "1. Tong quan",
            Language::En => "1. Overview",
        }
    }

    pub fn tab_displays(&self) -> &'static str {
        match self.lang {
            Language::Vi => "2. Man hinh",
            Language::En => "2. Displays",
        }
    }

    pub fn tab_devices(&self) -> &'static str {
        match self.lang {
            Language::Vi => "3. Thiet bi",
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
            Language::Vi => "DA GHEP CAP",
            Language::En => "CONNECTED",
        }
    }

    pub fn status_searching(&self) -> &'static str {
        match self.lang {
            Language::Vi => "DANG TIM KIEM",
            Language::En => "SEARCHING",
        }
    }

    pub fn status_idle(&self) -> &'static str {
        match self.lang {
            Language::Vi => "CHUA GHEP CAP",
            Language::En => "STANDBY",
        }
    }

    pub fn btn_pair_now(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Tim kiem & ghep cap",
            Language::En => "Search & Pair",
        }
    }

    pub fn btn_stop_search(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Dung tim kiem",
            Language::En => "Stop Searching",
        }
    }

    pub fn btn_disconnect(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Ngat ket noi",
            Language::En => "Disconnect",
        }
    }

    pub fn btn_minimize_tray(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Thu gon khay he thong",
            Language::En => "Minimize to Tray",
        }
    }

    pub fn section_connection(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Ket noi mang LAN / Wi-Fi",
            Language::En => "LAN / Wi-Fi Connection",
        }
    }

    pub fn label_this_pc(&self) -> &'static str {
        match self.lang {
            Language::Vi => "May nay",
            Language::En => "This PC",
        }
    }

    pub fn label_peer_pc(&self) -> &'static str {
        match self.lang {
            Language::Vi => "May ghep cap",
            Language::En => "Paired PC",
        }
    }

    pub fn label_manual_ip(&self) -> &'static str {
        match self.lang {
            Language::Vi => "IP truc tiep (tuy chon):",
            Language::En => "Direct IP (optional):",
        }
    }

    pub fn label_latency(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Do tre UDP (RTT):",
            Language::En => "UDP Latency (RTT):",
        }
    }

    pub fn section_startup(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Khoi dong & An toan",
            Language::En => "Startup & Failsafe",
        }
    }

    pub fn toggle_autostart(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Khoi dong cung Windows",
            Language::En => "Start with Windows",
        }
    }

    pub fn autostart_hint(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Tu dong tim kiem trong 60 giay. Neu khong ghep cap duoc se dung tim va thu gon xuong khay he thong; chuot/ban phim may nao dung rieng may do.",
            Language::En => "Auto-searches for 60s on boot. If no peer is found, stops searching and minimizes to tray; each laptop keeps its own mouse and keyboard.",
        }
    }

    pub fn rescue_hint(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Phim tat thu hoi khan cap: Ctrl+Alt+F12, Ctrl+Alt+Backspace hoac Pause. Tu dong thu hoi sau 1.2s neu mat ket noi.",
            Language::En => "Emergency reclaim hotkeys: Ctrl+Alt+F12, Ctrl+Alt+Backspace, or Pause. Auto-reclaims within 1.2s on disconnect.",
        }
    }

    pub fn displays_title(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Sap xep vi tri man hinh (Keo tha hoac dung phim mui ten)",
            Language::En => "Display Arrangement (Drag or use Arrow keys)",
        }
    }

    pub fn displays_hint(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Keo cum man hinh cua may kia dat sat bat ky canh nao cua may nay. Ho tro nhieu man hinh va tu dong bat dinh canh.",
            Language::En => "Drag the paired laptop's display cluster next to any edge of this PC. Supports multi-monitor setups with magnetic edge snapping.",
        }
    }

    pub fn preset_right(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Ben phai",
            Language::En => "Right",
        }
    }

    pub fn preset_left(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Ben trai",
            Language::En => "Left",
        }
    }

    pub fn preset_top(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Phia tren",
            Language::En => "Top",
        }
    }

    pub fn preset_bottom(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Phia duoi",
            Language::En => "Bottom",
        }
    }

    pub fn devices_need_pair(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Hay ghep cap 2 laptop de xem va chon thiet bi dung chung giua ca 2 may. Hien dang hien thi thiet bi cua may nay.",
            Language::En => "Pair both laptops to view and route shared devices across both machines. Currently showing local devices only.",
        }
    }

    pub fn section_mice(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Chuot (Chon de dung chung 2 may)",
            Language::En => "Mice (Check to share across both PCs)",
        }
    }

    pub fn section_keyboards(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Ban phim (Chon de dung chung 2 may)",
            Language::En => "Keyboards (Check to share across both PCs)",
        }
    }

    pub fn section_speakers(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Loa phat (Chon loa phat am thanh qua Wi-Fi)",
            Language::En => "Audio Output (Select speaker / stream over Wi-Fi)",
        }
    }

    pub fn audio_local_only(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Phat loa cuc bo (Khong truyen am thanh qua mang)",
            Language::En => "Local speakers only (No network audio stream)",
        }
    }

    pub fn btn_refresh_devices(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Quet lai thiet bi",
            Language::En => "Refresh Devices",
        }
    }

    pub fn section_clipboard(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Dong bo Clipboard 2 chieu (Ctrl+C chu & anh)",
            Language::En => "Two-way Clipboard Sync (Ctrl+C text & images)",
        }
    }

    pub fn toggle_clipboard(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Bat dong bo Clipboard tu dong",
            Language::En => "Enable automatic Clipboard sync",
        }
    }

    pub fn section_file_transfer(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Gui file nhanh giua 2 may",
            Language::En => "Quick File Transfer",
        }
    }

    pub fn btn_send_files(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Chon file de gui...",
            Language::En => "Select Files to Send...",
        }
    }

    pub fn btn_open_downloads(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Mo thu muc nhan file",
            Language::En => "Open Received Folder",
        }
    }

    pub fn drop_zone_hint(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Keo tha file vao cua so nay hoac bam nut tren de gui ngay sang may kia.",
            Language::En => "Drag and drop files onto this window or click above to send immediately.",
        }
    }

    pub fn label_save_folder(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Thu muc tu dong luu:",
            Language::En => "Auto-save folder:",
        }
    }

    pub fn nav_hint(&self) -> &'static str {
        match self.lang {
            Language::Vi => "Phim tat UI: [1-4] Chuyen tab  |  [Tab] Di chuyen  |  [Esc] Thu gon khay he thong",
            Language::En => "UI Keys: [1-4] Switch tabs  |  [Tab] Focus  |  [Esc] Minimize to tray",
        }
    }
}
