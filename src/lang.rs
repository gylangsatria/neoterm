//! UI language: `application.language` in `user.config` picks a `Lang`,
//! `t(lang, L::Key)` returns the string from the table below.
//!
//! ponytail: one Rust table instead of the dossier's `.locale` files; add a real
//! loader (see `rework/docs/01-architecture.md`) when contributor-maintained
//! translations or 5+ languages are needed.

/// A UI language; `id` matches WindTerm's `application.language` value.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub enum Lang {
    /// English (default, and the fallback for unknown codes).
    #[default]
    En,
    /// Bahasa Indonesia.
    Id,
}

impl Lang {
    /// The `application.language` code (`en`, `id`).
    pub fn id(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Id => "id",
        }
    }

    /// Name shown in the picker; always written in its own language.
    pub fn label(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::Id => "Bahasa Indonesia",
        }
    }

    pub fn all() -> [Lang; 2] {
        [Lang::En, Lang::Id]
    }

    /// Unknown/empty codes fall back to English; `id_ID.UTF-8` and `in` count as Indonesian.
    pub fn from_id(id: &str) -> Self {
        match id
            .trim()
            .to_ascii_lowercase()
            .split(['_', '-', '.', '@'])
            .next()
            .unwrap_or("")
        {
            "id" | "in" => Lang::Id,
            _ => Lang::En,
        }
    }

    /// Locale of the process (`LC_ALL`/`LC_MESSAGES`/`LANG`); English when unset.
    pub fn from_env() -> Self {
        for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(value) = std::env::var(key)
                && !value.is_empty()
            {
                return Self::from_id(&value);
            }
        }
        Lang::En
    }
}

/// One translatable string; each variant is a row of `EN_ID`, in the same order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(missing_docs)]
pub enum L {
    Settings,
    Save,
    Cancel,
    Language,
    Behaviour,
    FontSize,
    FontFamily,
    FontFamilyHint,
    Scrollback,
    WheelLines,
    Relock,
    RelockHint,
    ShellProgram,
    ShellProgramHint,
    WorkingDirectory,
    ToggleCaretBlink,
    ToggleCopyOnSelect,
    ToggleMiddlePaste,
    ToggleCtrlClickLink,
    TogglePasteDialog,
    ToggleCtrlEnterNewline,
    ToggleSidebar,
    CaptureKey,
    ShortcutHint,
    SaveSettings,
    SaveSettingsFailed,
    TabBarTooltip,
    NewTabTooltip,
    NewSessionTooltip,
    Sessions,
    NewSession,
    SessionsUnavailable,
    SessionsEmpty,
    LocalShellTag,
    Edit,
    Delete,
    SidebarModeSessions,
    SidebarModeExplorer,
    SidebarModeRemote,
    SidebarModeHistory,
    RemotePaneMissing,
    RemotePaneHowTo,
    RemoteFilesTip,
    RemoteFilesDisabledTip,
    ExplorerParentTip,
    Refresh,
    DownloadFailedNoHome,
    Downloaded,
    RemoteListingEmpty,
    FilterHistory,
    NewSessionTitle,
    EditSessionTitle,
    LocalShellNote,
    LocalShellCwdNote,
    Host,
    Port,
    User,
    Password,
    PasswordHint,
    KeyFile,
    KeyFileHint,
    KeyPassphrase,
    KeyPassphraseHint,
    ProxyCommand,
    ProxyCommandHint,
    AgentForward,
    AgentForwardNote,
    ReconnectDone,
    ReconnectFailed,
    Label,
    SessionNameHint,
    SftpBrowse,
    SftpBrowseNote,
    PasswordSessionOnly,
    HostRequired,
    CommandPalette,
    CommandPaletteMenuItem,
    CommandPaletteHint,
    SelectAll,
    AboutDesc,
    License,
    Paste,
    PasteAltScreen,
    ToggleOn,
    ToggleOff,
    Locked,
    Unlock,
    FindLabel,
    FindHint,
    EngineUnavailable,
    ScriptFailed,
    SessionProtocol,
    Connected,
    Disconnected,
    KeyModeLocal,
    KeyModeRemote,
    PasswordManager,
    SavedPasswords,
    NewPassword,
    EditPassword,
    PasswordsEmpty,
    Name,
    PasswordNameHint,
    PasswordUserHint,
    ManagerNeedsMaster,
    ManagerUnlocked,
    DeletePassword,
    UseSavedPassword,
    NoSavedPassword,
    PasswordEntryMissing,
    NameInvalid,
    NewProfile,
    ProfileName,
    ProfileNameHint,
    ProfileNameTaken,
    Profiles,
    ProfileActive,
    Switch,
    DeleteProfile,
    ConfirmDelete,
    ProfileDeleted,
    ProfileMasterPassword,
    ProfileMasterHint,
    ProfileCreateFailed,
    Upload,
    UploadFile,
    UploadRemoteFolder,
    UploadTo,
    UploadPathAbsolute,
    Uploaded,
    UploadFailed,
    UploadTip,
    UploadPathTip,
    LocalPathHint,
    LocalPathEmpty,
    LocalPathMissing,
    Download,
    DownloadTo,
    DownloadTip,
    ChooseFolder,
    ChooseFile,
    LocalFolderHint,
    DownloadFailed,
    Rename,
    RenameTo,
    Renamed,
    RenameFailed,
    DeleteRemoteFile,
    ConfirmDeleteRemote,
    Deleted,
    DeleteFailed,
    NewFolder,
    NewFolderHint,
    FolderCreatedIn,
    CreateFolderFailed,
    RemotePathRequired,
    RemoteNameInvalid,
    RemoteMenuTip,
    Connecting,
    ConnectingTo,
    Appearance,
    AppearanceSystem,
    AppearanceLight,
    AppearanceDark,
    AppearanceHint,
    Open,
    Transfers,
    ClearFinished,
    CancelTransfer,
    CancelTransferTip,
    PauseTransfer,
    ResumeTransfer,
    PhaseQueued,
    PhaseRunning,
    PhasePaused,
    PhaseDone,
    PhaseCancelled,
    PhaseFailed,
    QueuedUpload,
    QueuedDownload,
    Permissions,
    PermissionsHint,
    PermissionsInvalid,
    PermissionsSet,
    PermissionsFailed,
    SplitRight,
    SplitDown,
    ClosePane,
    RenamePane,
    SplitNeedsShell,
    SplitTooSmall,
    NewFile,
    NewFileHint,
    FileCreatedIn,
    CreateFileFailed,
    Duplicate,
    MoveLeft,
    MoveRight,
    CloseTab,
    RenameTab,
    HintMode,
    HintCopied,
}

/// `(English, Indonesian)` per `L`, in declaration order; `t` indexes this directly.
#[rustfmt::skip]
static EN_ID: [(&str, &str); 202] = [
    ("Settings", "Pengaturan"),
    ("Save", "Simpan"),
    ("Cancel", "Batal"),
    ("Language", "Bahasa"),
    ("Behaviour", "Perilaku"),
    ("Font size (px)", "Ukuran font (px)"),
    ("Font family", "Jenis font"),
    ("empty = built-in font", "kosong = font bawaan"),
    ("Scrollback (lines)", "Scrollback (baris)"),
    ("Wheel scroll lines", "Baris gulir roda"),
    ("Relock idle (s)", "Kunci ulang saat idle (s)"),
    ("0 = no auto-lock", "0 = tanpa auto-lock"),
    ("Shell program", "Program shell"),
    ("used by new shell tabs (Ctrl+Shift+T)", "dipakai tab shell baru (Ctrl+Shift+T)"),
    ("Working directory", "Direktori kerja"),
    ("Blinking cursor", "Kursor berkedip"),
    ("Copy on select", "Salin saat dipilih"),
    ("Middle-click paste", "Tempel dengan klik tengah"),
    ("Ctrl+click opens links", "Ctrl+klik membuka tautan"),
    ("Ask before pasting (alt screen)", "Tanya dulu sebelum menempel (layar alt)"),
    ("Ctrl+Enter opens a new line", "Ctrl+Enter buka baris baru"),
    ("Show sidebar", "Tampilkan sidebar"),
    ("press a key (Esc cancels)", "tekan tombol (Esc batal)"),
    ("Shortcuts need one modifier (Ctrl/Alt/Shift).", "Shortcut butuh satu modifier (Ctrl/Alt/Shift)."),
    ("Settings saved", "Pengaturan disimpan"),
    ("Settings not saved: ", "Pengaturan gagal disimpan: "),
    ("show/hide sidebar (Ctrl+Shift+B)", "tampilkan/sembunyikan sidebar (Ctrl+Shift+B)"),
    ("New shell tab (Ctrl+Shift+T)", "Tab shell baru (Ctrl+Shift+T)"),
    ("New session", "Sesi baru"),
    ("Sessions", "Sesi"),
    ("＋ New", "＋ Baru"),
    ("Opening new sessions is not available in this window.", "Membuka sesi baru tidak tersedia di jendela ini."),
    ("No sessions yet. Click New to add one.", "Belum ada sesi. Klik Baru untuk menambah."),
    ("{} (local shell)", "{} (shell lokal)"),
    ("edit", "ubah"),
    ("delete", "hapus"),
    ("Sessions", "Sesi"),
    ("Explorer", "Penjelajah"),
    ("Remote", "Remote"),
    ("History", "Riwayat"),
    ("This tab has no SFTP pane.", "Tab ini tidak punya pane SFTP."),
    ("Open an SSH session and check \"Browse remote files over SFTP\".", "Buat sesi SSH lalu centang \"Jelajahi file remote lewat SFTP\"."),
    ("Remote files (SFTP)", "File remote (SFTP)"),
    ("Remote files (SFTP) — open an SSH session with SFTP first", "File remote (SFTP) — buka sesi SSH dengan SFTP dulu"),
    ("parent folder", "folder induk"),
    ("refresh", "muat ulang"),
    ("$HOME is unknown, download cancelled", "$HOME tidak diketahui, unduhan dibatalkan"),
    ("{}: {} downloaded to {}", "{}: {} diunduh ke {}"),
    ("(empty)", "(kosong)"),
    ("filter history…", "saring riwayat…"),
    ("New Session", "Sesi Baru"),
    ("Edit Session", "Ubah Sesi"),
    ("A local shell session uses `$SHELL`.", "Sesi shell lokal memakai `$SHELL`."),
    ("The start directory follows the active tab.", "Direktori awal mengikuti tab yang sedang aktif."),
    ("Host", "Host"),
    ("Port", "Port"),
    ("User", "Pengguna"),
    ("Password", "Password"),
    ("needs a master password to be stored", "butuh master password untuk disimpan"),
    ("Key file", "File kunci"),
    ("~/.ssh/id_ed25519 (optional)", "~/.ssh/id_ed25519 (opsional)"),
    ("Key passphrase", "Passphrase kunci"),
    ("only for an encrypted key (optional)", "hanya untuk kunci terenkripsi (opsional)"),
    ("Proxy command", "Proxy command"),
    ("nc %h %p (optional; %h/%p/%r)", "nc %h %p (opsional; %h/%p/%r)"),
    ("Forward agent", "Teruskan agent"),
    ("offer $SSH_AUTH_SOCK to the server", "tawarkan $SSH_AUTH_SOCK ke server"),
    ("Session reconnected", "Sesi tersambung ulang"),
    ("Reconnect failed", "Sambung ulang gagal"),
    ("Label", "Label"),
    ("session name", "nama sesi"),
    ("Browse remote files over SFTP", "Jelajahi file remote lewat SFTP"),
    ("Opens the Remote pane in the sidebar once connected.", "Membuka pane Remote di sidebar setelah sesi terhubung."),
    ("This password is used for this run only; set a master password to store it.", "Password dipakai untuk sesi ini saja; set master password agar tersimpan."),
    ("host is required", "host wajib diisi"),
    ("Command palette", "Palet perintah"),
    ("Command palette…", "Palet perintah…"),
    ("filter action id / text", "saring id aksi / teks"),
    ("Select all", "Pilih semua"),
    ("GPU terminal emulator with SSH, SFTP, telnet and a scriptable statusbar.", "Emulator terminal GPU dengan SSH, SFTP, telnet dan statusbar yang bisa diskrip."),
    ("MIT license", "Lisensi MIT"),
    ("Paste", "Tempel"),
    ("Paste {} lines into the full-screen application?", "Tempel {} baris ke aplikasi layar penuh?"),
    ("on", "nyala"),
    ("off", "mati"),
    ("Screen locked. Enter the master password.", "Layar terkunci. Masukkan master password."),
    ("Unlock", "Buka kunci"),
    ("Find:", "Cari:"),
    ("regex", "regex"),
    ("script engine is not available", "engine script tidak tersedia"),
    ("unknown action: {}", "action tidak dikenal: {}"),
    ("Session protocol", "Protokol sesi"),
    ("Connected", "Terhubung"),
    ("Disconnected", "Terputus"),
    ("Local", "Lokal"),
    ("Remote", "Remote"),
    ("Password Manager", "Manajer Password"),
    ("Saved passwords", "Password tersimpan"),
    ("Add password", "Tambah password"),
    ("Edit password", "Ubah password"),
    ("No saved passwords in this profile yet.", "Belum ada password tersimpan di profil ini."),
    ("Name", "Nama"),
    ("label shown in the session dialog", "nama yang tampil di dialog sesi"),
    ("user name (optional)", "nama pengguna (opsional)"),
    ("Set a master password for this profile first.", "Set master password untuk profil ini dulu."),
    ("Saved passwords are unlocked for this run.", "Password tersimpan terbuka untuk sesi ini."),
    ("Delete password", "Hapus password"),
    ("Use saved password", "Pakai password tersimpan"),
    ("(none)", "(tidak ada)"),
    ("no saved password named", "tidak ada password tersimpan bernama"),
    ("name cannot be empty or start with a dot, and no / or \\", "nama tidak boleh kosong atau diawali titik, tanpa / atau \\"),
    ("New profile", "Profil baru"),
    ("Profile name", "Nama profil"),
    ("letters, digits, - and _", "huruf, angka, - dan _"),
    ("A profile with that name already exists.", "Profil dengan nama itu sudah ada."),
    ("Profiles", "Daftar profil"),
    ("active", "aktif"),
    ("Switch", "Ganti"),
    ("Delete profile", "Hapus profil"),
    ("delete this profile and all its data?", "hapus profil ini beserta seluruh datanya?"),
    ("profile {} deleted", "profil {} dihapus"),
    ("Master password (optional)", "Master password (opsional)"),
    ("empty = no master password", "kosong = tanpa master password"),
    ("profile not created: ", "profil gagal dibuat: "),
    ("Upload", "Unggah"),
    ("Upload file", "Unggah file"),
    ("ABSOLUTE remote folder", "folder remote ABSOLUT"),
    ("Upload to {}", "Unggah ke {}"),
    ("path must be absolute", "path harus absolut"),
    ("uploaded {} to {} ({})", "berhasil unggah {} ke {} ({})"),
    ("upload: {}", "unggah: {}"),
    ("Upload a local file over SFTP", "Unggah file lokal lewat SFTP"),
    ("Upload the file whose path is typed above", "Unggah file dengan path yang diketik di atas"),
    ("local file path", "path file lokal"),
    ("local file path is empty", "path file lokal masih kosong"),
    ("local file not found: {}", "file lokal tidak ditemukan: {}"),
    ("Download", "Unduh"),
    ("Download to {}", "Unduh ke {}"),
    ("Download the file to a local folder", "Unduh file ke folder lokal"),
    ("Choose a folder…", "Pilih folder…"),
    ("Choose a file…", "Pilih file…"),
    ("local folder", "folder lokal"),
    ("download failed: {}", "unduhan gagal: {}"),
    ("Rename", "Ubah nama"),
    ("Rename to", "Ubah nama menjadi"),
    ("renamed {} to {}", "{} diubah namanya jadi {}"),
    ("rename failed: {}", "gagal ubah nama: {}"),
    ("Delete file", "Hapus file"),
    ("delete this file?", "hapus file ini?"),
    ("deleted {}", "{} dihapus"),
    ("delete failed: {}", "gagal menghapus: {}"),
    ("New folder", "Folder baru"),
    ("new folder name", "nama folder baru"),
    ("folder {} created in {}", "folder {} dibuat di {}"),
    ("create folder failed: {}", "gagal membuat folder: {}"),
    ("remote folder must not be empty", "folder remote tidak boleh kosong"),
    ("name cannot contain /", "nama tidak boleh mengandung /"),
    ("right-click a file for download, rename or delete", "klik kanan file untuk unduh, ubah nama, atau hapus"),
    ("Connecting…", "Menyambungkan…"),
    ("Connecting to {}…", "Menyambungkan ke {}…"),
    ("appearance", "tampilan"),
    ("follow system", "ikut sistem"),
    ("light", "terang"),
    ("dark", "gelap"),
    ("colours follow the desktop theme; \"follow system\" reads the GNOME/KDE dark-mode setting", "warna mengikuti tema desktop; \"ikut sistem\" membaca setelan mode gelap GNOME/KDE"),
    ("Open", "Buka"),
    ("Transfers", "Transfer"),
    ("clear finished", "hapus yang selesai"),
    ("cancel all", "batalkan semua"),
    ("cancel queued transfers and stop the running one", "batalkan transfer antre dan hentikan yang sedang jalan"),
    ("pause", "jeda"),
    ("resume", "lanjutkan"),
    ("queued", "antre"),
    ("running", "jalan"),
    ("paused", "dijeda"),
    ("done", "selesai"),
    ("cancelled", "dibatalkan"),
    ("failed", "gagal"),
    ("uploading {} to {}…", "mengunggah {} ke {}…"),
    ("downloading {} to {}…", "mengunduh {} ke {}…"),
    ("Permissions", "Izin"),
    ("755 or rwxr-xr-x", "755 atau rwxr-xr-x"),
    ("use 3-4 octal digits or rwxr-xr-x", "pakai 3-4 digit oktal atau rwxr-xr-x"),
    ("permissions {} set on {}", "izin {} disetel pada {}"),
    ("set permissions failed: {}", "gagal menyetel izin: {}"),
    ("split right", "belah kanan"),
    ("split down", "belah bawah"),
    ("close pane", "tutup panel"),
    ("Rename Pane", "Ubah Nama Panel"),
    ("split needs a local shell tab (Ctrl+Shift+T)", "belah butuh tab shell lokal (Ctrl+Shift+T)"),
    ("pane too small to split", "panel terlalu kecil untuk dibelah"),
    ("New file", "File baru"),
    ("new file name", "nama file baru"),
    ("file {} created in {}", "file {} dibuat di {}"),
    ("create file failed: {}", "gagal membuat file: {}"),
    ("Duplicate", "Duplikat"),
    ("Move left", "Geser kiri"),
    ("Move right", "Geser kanan"),
    ("Close tab", "Tutup tab"),
    ("Rename Tab", "Ubah Nama Tab"),
    ("Hint mode: press a label, Esc cancels", "Mode hint: tekan label, Esc batal"),
    ("Copied", "Disalin"),
];

/// Every `(English, translation)` pair, in table order; the script engine builds its
/// `qsTr` lookup from this so `data/statusbar.json` needs no per-language copy.
pub fn pairs(lang: Lang) -> impl Iterator<Item = (&'static str, &'static str)> {
    EN_ID.iter().map(move |(en, id)| match lang {
        Lang::En => (*en, *en),
        Lang::Id => (*en, *id),
    })
}

/// The string for `key` in `lang`.
pub fn t(lang: Lang, key: L) -> &'static str {
    let (en, id) = EN_ID[key as usize];
    match lang {
        Lang::En => en,
        Lang::Id => id,
    }
}

/// Fill a template's `{}` blanks in order; extra values are appended (never dropped).
pub fn fill(lang: Lang, key: L, parts: &[&str]) -> String {
    let mut out = String::new();
    let mut rest = t(lang, key);
    for part in parts {
        match rest.find("{}") {
            Some(at) => {
                out.push_str(&rest[..at]);
                out.push_str(part);
                rest = &rest[at + 2..];
            }
            None => out.push_str(part),
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_round_trip_and_locales_are_understood() {
        assert_eq!(Lang::from_id("en"), Lang::En);
        assert_eq!(Lang::from_id("id"), Lang::Id);
        // Real-world locale strings, plus the legacy `in` code.
        assert_eq!(Lang::from_id("id_ID.UTF-8"), Lang::Id);
        assert_eq!(Lang::from_id("in"), Lang::Id);
        assert_eq!(Lang::from_id("en_US"), Lang::En);
        assert_eq!(Lang::from_id(""), Lang::En);
        assert_eq!(
            Lang::from_id("de"),
            Lang::En,
            "unknown codes fall back to English"
        );
        for lang in Lang::all() {
            assert_eq!(Lang::from_id(lang.id()), lang);
        }
    }

    #[test]
    fn languages_are_named_in_their_own_language() {
        assert_eq!(Lang::En.label(), "English");
        assert_eq!(Lang::Id.label(), "Bahasa Indonesia");
    }

    #[test]
    fn indonesian_actually_translates() {
        assert_eq!(t(Lang::En, L::Settings), "Settings");
        assert_eq!(t(Lang::Id, L::Settings), "Pengaturan");
        assert_eq!(t(Lang::Id, L::Save), "Simpan");
        // `qsTr` placeholders survive so `String.prototype.arg`/`format` still work.
        assert!(t(Lang::Id, L::PasteAltScreen).contains("{}"));
        assert!(t(Lang::Id, L::Downloaded).matches("{}").count() == 3);
    }

    #[test]
    fn pairs_cover_every_row_and_english_maps_to_itself() {
        let count = pairs(Lang::En).count();
        assert!(count > 80, "only {count} entries");
        assert!(pairs(Lang::En).all(|(en, tr)| en == tr));
        assert!(
            pairs(Lang::Id).any(|(en, tr)| en != tr),
            "no Indonesian difference at all"
        );
        // Every row is at least a real, non-empty string.
        assert!(pairs(Lang::Id).all(|(_, tr)| !tr.is_empty()));
    }

    #[test]
    fn every_key_indexes_its_own_row() {
        // `L` is a positional index into `EN_ID`; a mismatch swaps two dialogs' strings.
        let count = L::HintCopied as usize + 1;
        assert_eq!(count, EN_ID.len(), "L dan EN_ID tidak sejajar");
        assert_eq!(t(Lang::En, L::Upload), "Upload");
        assert_eq!(t(Lang::En, L::Download), "Download");
        assert_eq!(
            t(Lang::En, L::RemoteMenuTip),
            "right-click a file for download, rename or delete"
        );
        assert_eq!(t(Lang::Id, L::Open), "Buka");
    }
}
