fn main() {
    #[cfg(target_os = "windows")]
    {
        let out_dir = match std::env::var("OUT_DIR") {
            Ok(d) => std::path::PathBuf::from(d),
            Err(_) => return,
        };

        let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
        if target_env == "gnu" {
            let src = std::path::Path::new(r"C:\Windows\System32\shlwapi.dll");
            let dst = out_dir.join("shlwapi.dll");
            if src.exists() && !dst.exists() {
                let _ = std::fs::copy(src, &dst);
            }
            println!("cargo:rustc-link-search=native={}", out_dir.display());
        }

        // Embed Win32 RT_MANIFEST (ID=1, Type=24) requesting `requireAdministrator` in release builds
        // so WH_MOUSE_LL / WH_KEYBOARD_LL / SendInput work seamlessly over Elevated windows
        // (Task Manager, Admin PowerShell/CMD, Device Manager, installers) under Windows UIPI.
        // Skipped in debug/test profile so `cargo test` can run in a non-elevated terminal.
        let target_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
        let profile = std::env::var("PROFILE").unwrap_or_default();
        if target_arch == "x86_64" && profile == "release" {
            let manifest_obj = out_dir.join("uac_manifest.o");
            let coff = build_manifest_coff_x64(UAC_MANIFEST_XML.as_bytes());
            if std::fs::write(&manifest_obj, coff).is_ok() {
                println!(
                    "cargo:rustc-link-arg-bin=mouse-key-cross={}",
                    manifest_obj.display()
                );
            }
        }
    }
}

#[cfg(target_os = "windows")]
const UAC_MANIFEST_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity version="0.2.0.0" processorArchitecture="amd64" name="MouseKeyCross" type="win32"/>
  <description>MouseKeyCross - Ultra-low-latency LAN Mouse, Keyboard, Audio &amp; Clipboard Sharing</description>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="requireAdministrator" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
</assembly>
"#;

/// Builds a minimal, spec-compliant x86_64 PE/COFF `.o` containing a `.rsrc` section with a single
/// `RT_MANIFEST` (Type = 24, ID = 1, Lang = 0x0409) entry — zero external tools (`rc.exe`/`windres`) required.
#[cfg(target_os = "windows")]
fn build_manifest_coff_x64(manifest: &[u8]) -> Vec<u8> {
    // Layout of `.rsrc` section:
    //   0x00 (24B): Root dir (16B header + 8B entry -> Type 24 = RT_MANIFEST, subdir at 0x18)
    //   0x18 (24B): Type dir (16B header + 8B entry -> ID 1 = CREATEPROCESS_MANIFEST_RESOURCE_ID, subdir at 0x30)
    //   0x30 (24B): Name dir (16B header + 8B entry -> Lang 0x0409, data entry at 0x48)
    //   0x48 (16B): IMAGE_RESOURCE_DATA_ENTRY (OffsetToData = 0x58 [relocated via ADDR32NB], Size = manifest.len())
    //   0x58 (...): Raw UTF-8 manifest bytes (padded to 4-byte boundary)
    let mut rsrc = Vec::with_capacity(0x58 + manifest.len() + 4);

    let push_dir = |buf: &mut Vec<u8>, id: u32, offset_or_subdir: u32| {
        buf.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
        buf.extend_from_slice(&0u32.to_le_bytes()); // TimeDateStamp
        buf.extend_from_slice(&0u16.to_le_bytes()); // MajorVersion
        buf.extend_from_slice(&0u16.to_le_bytes()); // MinorVersion
        buf.extend_from_slice(&0u16.to_le_bytes()); // NumberOfNamedEntries
        buf.extend_from_slice(&1u16.to_le_bytes()); // NumberOfIdEntries
        buf.extend_from_slice(&id.to_le_bytes());
        buf.extend_from_slice(&offset_or_subdir.to_le_bytes());
    };

    const SUBDIR_BIT: u32 = 0x8000_0000;
    push_dir(&mut rsrc, 24, SUBDIR_BIT | 0x18); // RT_MANIFEST -> 0x18
    push_dir(&mut rsrc, 1, SUBDIR_BIT | 0x30); // Resource ID 1 -> 0x30
    push_dir(&mut rsrc, 0x0409, 0x48); // EN-US -> Data entry at 0x48

    // IMAGE_RESOURCE_DATA_ENTRY at 0x48
    rsrc.extend_from_slice(&0x58u32.to_le_bytes()); // OffsetToData (base offset inside .rsrc; relocated by ADDR32NB)
    rsrc.extend_from_slice(&(manifest.len() as u32).to_le_bytes()); // Size
    rsrc.extend_from_slice(&0u32.to_le_bytes()); // CodePage
    rsrc.extend_from_slice(&0u32.to_le_bytes()); // Reserved

    // Manifest payload at 0x58
    rsrc.extend_from_slice(manifest);
    while rsrc.len() % 4 != 0 {
        rsrc.push(0);
    }

    // COFF layout:
    //   0x00 (20B): IMAGE_FILE_HEADER
    //   0x14 (40B): IMAGE_SECTION_HEADER (".rsrc\0\0\0")
    //   0x3C (rsrc.len()): .rsrc raw data
    //   reloc_off (10B): 1 IMAGE_RELOCATION (VirtualAddress=0x48, SymbolTableIndex=0, Type=IMAGE_REL_AMD64_ADDR32NB=3)
    //   sym_off (18B): 1 IMAGE_SYMBOL (".rsrc\0\0\0", SectionNumber=1, StorageClass=IMAGE_SYM_CLASS_STATIC=3)
    //   str_off (4B): empty string table (size = 4)
    let raw_data_ptr: u32 = 20 + 40;
    let reloc_ptr: u32 = raw_data_ptr + rsrc.len() as u32;
    let sym_ptr: u32 = reloc_ptr + 10;

    let mut out = Vec::with_capacity(sym_ptr as usize + 18 + 4);

    // IMAGE_FILE_HEADER (20 bytes)
    out.extend_from_slice(&0x8664u16.to_le_bytes()); // Machine = IMAGE_FILE_MACHINE_AMD64
    out.extend_from_slice(&1u16.to_le_bytes()); // NumberOfSections = 1
    out.extend_from_slice(&0u32.to_le_bytes()); // TimeDateStamp
    out.extend_from_slice(&sym_ptr.to_le_bytes()); // PointerToSymbolTable
    out.extend_from_slice(&1u32.to_le_bytes()); // NumberOfSymbols = 1
    out.extend_from_slice(&0u16.to_le_bytes()); // SizeOfOptionalHeader
    out.extend_from_slice(&0u16.to_le_bytes()); // Characteristics

    // IMAGE_SECTION_HEADER (40 bytes)
    out.extend_from_slice(b".rsrc\0\0\0"); // Name
    out.extend_from_slice(&0u32.to_le_bytes()); // VirtualSize
    out.extend_from_slice(&0u32.to_le_bytes()); // VirtualAddress
    out.extend_from_slice(&(rsrc.len() as u32).to_le_bytes()); // SizeOfRawData
    out.extend_from_slice(&raw_data_ptr.to_le_bytes()); // PointerToRawData
    out.extend_from_slice(&reloc_ptr.to_le_bytes()); // PointerToRelocations
    out.extend_from_slice(&0u32.to_le_bytes()); // PointerToLinenumbers
    out.extend_from_slice(&1u16.to_le_bytes()); // NumberOfRelocations = 1
    out.extend_from_slice(&0u16.to_le_bytes()); // NumberOfLinenumbers
    // IMAGE_SCN_CNT_INITIALIZED_DATA (0x40) | IMAGE_SCN_MEM_READ (0x40000000) | IMAGE_SCN_ALIGN_4BYTES (0x00300000)
    out.extend_from_slice(&0x4030_0040u32.to_le_bytes());

    // .rsrc raw data
    out.extend_from_slice(&rsrc);

    // IMAGE_RELOCATION (10 bytes): patch OffsetToData at .rsrc+0x48 with RVA of .rsrc + 0x58
    out.extend_from_slice(&0x48u32.to_le_bytes()); // VirtualAddress
    out.extend_from_slice(&0u32.to_le_bytes()); // SymbolTableIndex = 0 (".rsrc")
    out.extend_from_slice(&3u16.to_le_bytes()); // Type = IMAGE_REL_AMD64_ADDR32NB

    // IMAGE_SYMBOL (18 bytes): section symbol ".rsrc"
    out.extend_from_slice(b".rsrc\0\0\0"); // ShortName
    out.extend_from_slice(&0u32.to_le_bytes()); // Value = 0
    out.extend_from_slice(&1i16.to_le_bytes()); // SectionNumber = 1
    out.extend_from_slice(&0u16.to_le_bytes()); // Type = 0
    out.push(3); // StorageClass = IMAGE_SYM_CLASS_STATIC
    out.push(0); // NumberOfAuxSymbols = 0

    // String table (4 bytes: length = 4, empty)
    out.extend_from_slice(&4u32.to_le_bytes());

    out
}
