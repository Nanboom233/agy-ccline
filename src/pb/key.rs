//! Local `agy` executable key extraction and `agy-key.json` caching.
//!
//! Finds the local Go `agy` binary and extracts its 32-byte `.pb` AES key from `setUpTrajectorySaver`.
//! Caches the key in `agy-key.json` keyed by binary path, byte size, and modification time.
use super::{cache_header, file_fingerprint, read_cache_json, read_file_at, validate_cache_header};
use crate::is_transient_io;
use serde_json::{json, Value};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

/// One file-backed executable section as `(virtual_address, file_offset, file_size)`.
type Section = (u64, u64, u64);

/// Header fields from a Go executable's runtime function-lookup table (`pclntab`).
struct PcHeader {
    /// Total number of function entries in the Go function-offset table.
    nfunc: u64,
    /// Byte offset from the start of the Go function-lookup table to the NUL-separated function names.
    funcname_offset: u64,
    /// Byte offset in the Go function-lookup table to the compilation-unit table after the function names.
    cu_offset: u64,
    /// Byte offset from the start of the Go function-lookup table to the function-entry offset table.
    pcln_offset: u64,
    /// Byte length of the function-entry offset table (`nfunc * 8 + 4`).
    functab_len: u64,
}

/// Parsed Mach-O, PE, or ELF executable metadata needed to locate the embedded encryption key.
struct ContainerInfo {
    /// True for ARM64 code, false for AMD64 code.
    is_arm64: bool,
    /// File-backed executable sections that map virtual addresses to file offsets.
    sections: Vec<Section>,
    /// File byte offset where the Go runtime function-lookup table starts.
    pcln_offset: u64,
    /// Remaining bytes from `pcln_offset` to the end of the section containing the Go function-lookup table.
    pcln_size: u64,
    /// Base virtual address added to each Go function table relative offset to compute a function's runtime address.
    text_base: u64,
    /// Validated Go function-lookup table header.
    header: PcHeader,
}

/// Resolves the 32-byte `.pb` AES key from `agy-key.json` or the `agy` executable.
///
/// Extracts from the executable on a cache miss or when `use_cache` is false.
/// The boolean marks whether `agy-key.json` supplied the key.
pub(super) fn resolve_key(
    home: &Path,
    user_root: Option<&Path>,
    use_cache: bool,
) -> io::Result<Option<([u8; 32], bool)>> {
    let Some((binary, metadata)) = discover_executable(home)? else {
        return Ok(None);
    };
    let fingerprint = file_fingerprint(&metadata);
    if use_cache {
        if let (Some(user_root), Some(fingerprint)) = (user_root, fingerprint) {
            if let Some(value) = read_cache_json(&user_root.join("agy-key.json")) {
                if validate_cache_header(&value, 1, &binary, fingerprint) {
                    let key_hex = value.get("key_hex").and_then(Value::as_str).unwrap_or("");
                    if let Some(key) = hex_decode_32(key_hex) {
                        return Ok(Some((key, true)));
                    }
                }
            }
        }
    }
    match extract_key(&binary) {
        Ok(key) => {
            if let Some(user_root) = user_root {
                if let Some(fingerprint) = file_fingerprint(&metadata) {
                    let mut value = cache_header(1, &binary, fingerprint);
                    value.insert("key_hex".to_owned(), json!(hex_encode(&key)));
                    let _ = crate::write_json_atomic(
                        &user_root.join("agy-key.json"),
                        &Value::Object(value),
                    );
                }
            }
            Ok(Some((key, false)))
        }
        Err(error) if is_transient_io(&error) => Err(error),
        Err(_) => Ok(None),
    }
}

fn discover_executable(home: &Path) -> io::Result<Option<(PathBuf, fs::Metadata)>> {
    // Check AGY_BIN, PATH, then the default install path. Propagate only transient I/O errors.
    if let Some(path) = crate::non_empty_env("AGY_BIN").map(PathBuf::from) {
        if let Some(metadata) = executable_metadata(&path)? {
            return Ok(Some((path, metadata)));
        }
    }
    let mut candidates = Vec::new();
    if let Some(paths) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&paths) {
            candidates.push(directory.join(if cfg!(windows) { "agy.exe" } else { "agy" }));
        }
    }
    #[cfg(windows)]
    {
        if let Some(local) = crate::non_empty_env("LOCALAPPDATA").map(PathBuf::from) {
            candidates.push(local.join("agy").join("bin").join("agy.exe"));
        }
        candidates.push(home.join("AppData/Local/agy/bin/agy.exe"));
    }
    #[cfg(not(windows))]
    {
        candidates.push(home.join(".local/bin/agy"));
    }
    for candidate in candidates {
        match executable_metadata(&candidate) {
            Ok(Some(metadata)) => return Ok(Some((candidate, metadata))),
            Ok(None) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

fn executable_metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if is_transient_io(&error) => return Err(error),
        Err(_) => return Ok(None),
    };
    if !metadata.is_file() {
        return Ok(None);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return Ok(None);
        }
    }
    Ok(Some(metadata))
}

fn extract_key(path: &Path) -> io::Result<[u8; 32]> {
    // Resolve setUpTrajectorySaver and WithEncryptionKey.func1 in Go pclntab, then scan machine code for the 32-byte key copy.
    let mut file = File::open(path)?;
    let file_len = file.metadata()?.len();
    let container = match parse_macho(&mut file, file_len)? {
        Some(container) => container,
        None => match parse_pe(&mut file, file_len)? {
            Some(container) => container,
            None => parse_elf(&mut file, file_len)?.ok_or_else(|| {
                fail("unrecognized executable container (expected Mach-O, PE, or ELF)")
            })?,
        },
    };
    let (setup_va, setup_len, closure_va) = find_functions(
        &mut file,
        container.pcln_offset,
        container.pcln_size,
        &container.header,
        container.text_base,
    )?;
    let setup_offset = section_for_va(&container.sections, setup_va, setup_len)
        .ok_or_else(|| fail("Go setup function is outside file-backed sections"))?;
    let setup_len =
        usize::try_from(setup_len).map_err(|_| fail("Go setup function length overflows usize"))?;
    let mut code = vec![0; setup_len];
    read_file_at(&mut file, setup_offset, &mut code)?;
    let key_va = if container.is_arm64 {
        decode_arm64_key(&code, setup_va, closure_va)
    } else {
        decode_amd64_key(&code, setup_va, closure_va)
    }
    .ok_or_else(|| fail("Go setup function has no recognizable key-copy sequence"))?;
    let key_offset = section_for_va(&container.sections, key_va, 32)
        .ok_or_else(|| fail("encryption key is outside file-backed sections"))?;
    let mut key = [0; 32];
    read_file_at(&mut file, key_offset, &mut key)?;
    Ok(key)
}

fn parse_macho(file: &mut File, file_len: u64) -> io::Result<Option<ContainerInfo>> {
    let mut header = [0; 32];
    if file_len < header.len() as u64 {
        return Ok(None);
    }
    read_file_at(file, 0, &mut header)?;
    // Mach-O 64-bit magic.
    if le_u32(&header, 0)? != 0xfeedfacf {
        return Ok(None);
    }
    // CPU type: arm64 or x86_64.
    let is_arm64 = match le_u32(&header, 4)? {
        0x0100_000c => true,
        0x0100_0007 => false,
        _ => return Err(fail("unsupported Mach-O CPU type")),
    };
    let ncmds = le_u32(&header, 16)?;
    let sizeofcmds = u64::from(le_u32(&header, 20)?);
    let commands_end = 32u64
        .checked_add(sizeofcmds)
        .ok_or_else(|| fail("Mach-O load command size overflow"))?;
    if commands_end > file_len {
        return Err(fail("Mach-O load commands exceed file length"));
    }
    let mut commands = vec![
        0;
        usize::try_from(sizeofcmds)
            .map_err(|_| fail("Mach-O load command size overflows usize"))?
    ];
    read_file_at(file, 32, &mut commands)?;
    let mut sections = Vec::new();
    let mut lrodata = Vec::new();
    let mut gopclntab = Vec::new();
    let mut text = None;
    let mut command_offset = 0usize;
    for _ in 0..ncmds {
        let cmd = le_u32(&commands, command_offset)?;
        let cmdsize = usize::try_from(le_u32(&commands, command_offset + 4)?)
            .map_err(|_| fail("Mach-O load command length overflows usize"))?;
        if cmdsize < 8 {
            return Err(fail("Mach-O load command is shorter than 8 bytes"));
        }
        let command_end = command_offset
            .checked_add(cmdsize)
            .ok_or_else(|| fail("Mach-O load command offset overflow"))?;
        if command_end > commands.len() {
            return Err(fail("Mach-O load command exceeds command table"));
        }
        // LC_SEGMENT_64 carries section headers.
        if cmd == 0x19 {
            if cmdsize < 72 {
                return Err(fail("Mach-O segment command is shorter than 72 bytes"));
            }
            let nsects = usize::try_from(le_u32(&commands, command_offset + 64)?)
                .map_err(|_| fail("Mach-O section count overflows usize"))?;
            if 72usize
                .checked_add(
                    nsects
                        .checked_mul(80)
                        .ok_or_else(|| fail("Mach-O section table overflow"))?,
                )
                .ok_or_else(|| fail("Mach-O section table overflow"))?
                > cmdsize
            {
                return Err(fail("Mach-O sections exceed segment command"));
            }
            let mut section_at = command_offset + 72;
            for _ in 0..nsects {
                let raw = commands
                    .get(section_at..section_at + 80)
                    .ok_or_else(|| fail("Mach-O section table is truncated"))?;
                section_at += 80;
                let section_name = nul_text(&raw[..16]);
                let segment_name = nul_text(&raw[16..32]);
                let addr = le_u64(raw, 32)?;
                let size = le_u64(raw, 40)?;
                let offset = u64::from(le_u32(raw, 48)?);
                let flags = le_u32(raw, 64)?;
                let section_type = flags & 0xff;
                // Zero-fill sections have no file bytes.
                if size == 0 || matches!(section_type, 0x1 | 0x12 | 0x17) {
                    continue;
                }
                if offset
                    .checked_add(size)
                    .ok_or_else(|| fail("Mach-O section range overflow"))?
                    > file_len
                {
                    return Err(fail("Mach-O section extends past end of file"));
                }
                sections.push((addr, offset, size));
                if segment_name != "__TEXT" {
                    continue;
                }
                match section_name {
                    "__lrodata_gopcln" => lrodata.push((offset, size)),
                    "__gopclntab" => gopclntab.push((offset, size)),
                    "__text" => text = Some(addr),
                    _ => {}
                }
            }
        }
        command_offset = command_end;
    }
    lrodata.extend(gopclntab);
    let quantum = if is_arm64 { 4 } else { 1 };
    let mut pcln = None;
    for (offset, size) in lrodata {
        if let Some((relative, header)) = find_pcln(file, offset, size, quantum)? {
            pcln = Some((offset + relative, size - relative, header));
            break;
        }
    }
    let (pcln_offset, pcln_size, header) =
        pcln.ok_or_else(|| fail("Go pclntab not found in Mach-O __TEXT"))?;
    let text_base = text.ok_or_else(|| fail("Mach-O __TEXT.__text section missing"))?;
    Ok(Some(ContainerInfo {
        is_arm64,
        sections,
        pcln_offset,
        pcln_size,
        text_base,
        header,
    }))
}

fn parse_pe(file: &mut File, file_len: u64) -> io::Result<Option<ContainerInfo>> {
    let mut dos = [0; 64];
    if file_len < dos.len() as u64 {
        return Ok(None);
    }
    read_file_at(file, 0, &mut dos)?;
    // DOS MZ header stores the PE offset at byte 60.
    if &dos[..2] != b"MZ" {
        return Ok(None);
    }
    let pe_offset = u64::from(le_u32(&dos, 60)?);
    let mut coff = [0; 24];
    if pe_offset
        .checked_add(24)
        .ok_or_else(|| fail("PE header offset overflow"))?
        > file_len
    {
        return Err(fail("PE header exceeds file length"));
    }
    read_file_at(file, pe_offset, &mut coff)?;
    // PE signature.
    if &coff[..4] != b"PE\0\0" {
        return Err(fail("missing PE signature"));
    }
    // IMAGE_FILE_MACHINE_AMD64 or ARM64.
    let is_arm64 = match le_u16(&coff, 4)? {
        0x8664 => false,
        0xaa64 => true,
        _ => return Err(fail("unsupported PE machine type")),
    };
    let section_count = le_u16(&coff, 6)?;
    let optional_len = u64::from(le_u16(&coff, 20)?);
    let optional_offset = pe_offset + 24;
    let table_offset = optional_offset
        .checked_add(optional_len)
        .ok_or_else(|| fail("PE section table offset overflow"))?;
    let table_len = u64::from(section_count) * 40;
    if table_offset
        .checked_add(table_len)
        .ok_or_else(|| fail("PE section table exceeds file length"))?
        > file_len
    {
        return Err(fail("PE section table exceeds file length"));
    }
    let mut optional = vec![
        0;
        usize::try_from(optional_len)
            .map_err(|_| fail("PE optional header length overflows usize"))?
    ];
    read_file_at(file, optional_offset, &mut optional)?;
    let image_base = le_u64(&optional, 24)?;
    let mut table = vec![
        0;
        usize::try_from(table_len)
            .map_err(|_| fail("PE section table length overflows usize"))?
    ];
    read_file_at(file, table_offset, &mut table)?;
    let mut sections = Vec::new();
    let mut scan = Vec::new();
    let mut text_va = None;
    for raw in table.chunks(40) {
        let name = nul_text(&raw[..8]);
        let virtual_address = u64::from(le_u32(raw, 12)?);
        let raw_size = u64::from(le_u32(raw, 16)?);
        let raw_offset = u64::from(le_u32(raw, 20)?);
        let characteristics = le_u32(raw, 36)?;
        if raw_size == 0 {
            continue;
        }
        if raw_offset
            .checked_add(raw_size)
            .ok_or_else(|| fail("PE section range overflow"))?
            > file_len
        {
            return Err(fail("PE section extends past end of file"));
        }
        let va = image_base
            .checked_add(virtual_address)
            .ok_or_else(|| fail("PE section virtual address overflow"))?;
        if name == ".text" {
            text_va = Some(va);
        }
        // IMAGE_SCN_MEM_EXECUTE and IMAGE_SCN_MEM_READ.
        let executable = characteristics & 0x2000_0000 != 0;
        let readable = characteristics & 0x4000_0000 != 0;
        sections.push((va, raw_offset, raw_size));
        if readable && !executable {
            scan.push((name == ".rdata", raw_offset, raw_size));
        }
    }
    let quantum = if is_arm64 { 4 } else { 1 };
    let mut pcln = None;
    for rdata_first in [true, false] {
        for &(is_rdata, offset, size) in &scan {
            if is_rdata != rdata_first {
                continue;
            }
            if let Some((relative, header)) = find_pcln(file, offset, size, quantum)? {
                pcln = Some((offset + relative, size - relative, header));
                break;
            }
        }
        if pcln.is_some() {
            break;
        }
    }
    let (pcln_offset, pcln_size, header) =
        pcln.ok_or_else(|| fail("Go pclntab not found in PE readable sections"))?;
    let text_base = text_va.ok_or_else(|| fail("PE .text section missing"))?;
    Ok(Some(ContainerInfo {
        is_arm64,
        sections,
        pcln_offset,
        pcln_size,
        text_base,
        header,
    }))
}

fn parse_elf(file: &mut File, file_len: u64) -> io::Result<Option<ContainerInfo>> {
    let mut ident = [0; 64];
    if file_len < ident.len() as u64 {
        return Ok(None);
    }
    read_file_at(file, 0, &mut ident)?;
    if &ident[..4] != b"\x7fELF" {
        return Ok(None);
    }
    // ELFCLASS64 and little-endian only.
    if ident[4] != 2 || ident[5] != 1 {
        return Err(fail("unsupported ELF class or endianness"));
    }
    let elf_type = le_u16(&ident, 16)?;
    // ET_EXEC or ET_DYN (PIE).
    if !matches!(elf_type, 2 | 3) {
        return Err(fail("unsupported ELF type"));
    }
    // EM_X86_64 or EM_AARCH64.
    let is_arm64 = match le_u16(&ident, 18)? {
        62 => false,
        183 => true,
        _ => return Err(fail("unsupported ELF machine type")),
    };
    let section_offset = le_u64(&ident, 40)?;
    let section_entry_len = u64::from(le_u16(&ident, 58)?);
    let section_count = u64::from(le_u16(&ident, 60)?);
    let strings_index = u64::from(le_u16(&ident, 62)?);
    if section_entry_len < 64 || section_count == 0 || strings_index >= section_count {
        return Err(fail("invalid ELF section table header"));
    }
    let table_len = section_entry_len
        .checked_mul(section_count)
        .ok_or_else(|| fail("ELF section table size overflow"))?;
    if section_offset
        .checked_add(table_len)
        .ok_or_else(|| fail("ELF section table offset overflow"))?
        > file_len
    {
        return Err(fail("ELF section table exceeds file length"));
    }
    let mut table = vec![
        0;
        usize::try_from(table_len)
            .map_err(|_| fail("ELF section table length overflows usize"))?
    ];
    read_file_at(file, section_offset, &mut table)?;
    let string_at = usize::try_from(strings_index)
        .map_err(|_| fail("ELF string table index overflows usize"))?
        .checked_mul(section_entry_len as usize)
        .ok_or_else(|| fail("ELF string table offset overflow"))?;
    let string_raw = table
        .get(string_at..string_at + 64)
        .ok_or_else(|| fail("ELF string table section header is truncated"))?;
    let strings_offset = le_u64(string_raw, 24)?;
    let strings_size = le_u64(string_raw, 32)?;
    if strings_offset
        .checked_add(strings_size)
        .ok_or_else(|| fail("ELF string table range overflow"))?
        > file_len
    {
        return Err(fail("ELF string table exceeds file length"));
    }
    let mut strings = vec![
        0;
        usize::try_from(strings_size)
            .map_err(|_| fail("ELF string table length overflows usize"))?
    ];
    read_file_at(file, strings_offset, &mut strings)?;
    let mut sections = Vec::new();
    let mut lrodata = Vec::new();
    let mut gopclntab = Vec::new();
    let mut data_gopclntab = Vec::new();
    let mut text = None;
    let mut module = None;
    let mut rela = None;
    for raw in table.chunks_exact(section_entry_len as usize) {
        let name_offset = usize::try_from(le_u32(raw, 0)?)
            .map_err(|_| fail("ELF section name offset overflows usize"))?;
        let name = strings
            .get(name_offset..)
            .and_then(|bytes| {
                let end = bytes.iter().position(|byte| *byte == 0)?;
                std::str::from_utf8(&bytes[..end]).ok()
            })
            .unwrap_or("");
        let kind = le_u32(raw, 4)?;
        let flags = le_u64(raw, 8)?;
        let address = le_u64(raw, 16)?;
        let offset = le_u64(raw, 24)?;
        let size = le_u64(raw, 32)?;
        let entry_size = le_u64(raw, 56)?;
        // SHT_NOBITS has no file bytes.
        let file_backed = kind != 8 && size > 0;
        let in_bounds = file_backed && offset.checked_add(size).is_some_and(|end| end <= file_len);
        // SHF_ALLOC sections are addressable at runtime.
        if file_backed && flags & 0x2 != 0 {
            if !in_bounds {
                return Err(fail("ELF allocated section extends past end of file"));
            }
            sections.push((address, offset, size));
        }
        if !in_bounds {
            continue;
        }
        match name {
            ".lrodata" => lrodata.push((offset, size, address)),
            ".gopclntab" => gopclntab.push((offset, size, address)),
            ".data.rel.ro.gopclntab" => data_gopclntab.push((offset, size, address)),
            ".text" => text = Some(address),
            ".go.module" => module = Some((address, size)),
            ".rela.dyn" => rela = Some((kind, offset, size, entry_size)),
            _ => {}
        }
    }
    let quantum = if is_arm64 { 4 } else { 1 };
    let mut pcln = None;
    for candidates in [&lrodata, &gopclntab, &data_gopclntab] {
        for &(offset, size, address) in candidates {
            if let Some((relative, header)) = find_pcln(file, offset, size, quantum)? {
                pcln = Some((
                    offset + relative,
                    size - relative,
                    address + relative,
                    header,
                ));
                break;
            }
        }
        if pcln.is_some() {
            break;
        }
    }
    let (pcln_offset, pcln_size, pcln_va, header) =
        pcln.ok_or_else(|| fail("Go pclntab not found in ELF"))?;
    let text_addr = text.ok_or_else(|| fail("ELF .text section missing"))?;
    let mut text_base = text_addr;
    // In PIE Go ELF binaries, .rela.dyn entries at .go.module+0 (pclntab) and +176 (text_base) give runtime VAs.
    if elf_type == 3 {
        if let Some((module_addr, module_size)) = module {
            if module_size < 184 {
                return Err(fail("ELF .go.module smaller than 184 bytes"));
            }
            let (kind, offset, size, entry_size) =
                rela.ok_or_else(|| fail("ELF .go.module missing .rela.dyn"))?;
            let entry_len = if entry_size >= 24 { entry_size } else { 24 };
            if kind != 4 || size == 0 || size % entry_len != 0 {
                return Err(fail("malformed ELF .rela.dyn section"));
            }
            let rela_end = offset
                .checked_add(size)
                .ok_or_else(|| fail("ELF .rela.dyn range overflow"))?;
            if rela_end > file_len {
                return Err(fail("ELF .rela.dyn exceeds file length"));
            }
            // R_AARCH64_RELATIVE or R_X86_64_RELATIVE.
            let relocation_type = if is_arm64 { 1027 } else { 8 };
            let module_target = module_addr
                .checked_add(176)
                .ok_or_else(|| fail("ELF .go.module address overflow"))?;
            let mut pc_header = None;
            scan_chunks(file, offset, size, entry_len as usize, |chunk, base| {
                let remainder = (base - offset) % entry_len;
                let skip = ((entry_len - remainder) % entry_len) as usize;
                for entry in chunk[skip..].chunks_exact(entry_len as usize) {
                    let Ok(target) = le_u64(entry, 0) else {
                        continue;
                    };
                    let Ok(info) = le_u64(entry, 8) else {
                        continue;
                    };
                    if (info & 0xffff_ffff) != relocation_type {
                        continue;
                    }
                    let Ok(addend) = le_u64(entry, 16) else {
                        continue;
                    };
                    if target == module_addr {
                        pc_header = Some(addend);
                    }
                    if target == module_target {
                        text_base = addend;
                    }
                }
                false
            })?;
            if pc_header.is_some_and(|value| value != pcln_va) {
                return Err(fail("ELF .go.module pclntab relocation mismatch"));
            }
        }
    }
    Ok(Some(ContainerInfo {
        is_arm64,
        sections,
        pcln_offset,
        pcln_size,
        text_base,
        header,
    }))
}

fn find_pcln(
    file: &mut File,
    start: u64,
    len: u64,
    quantum: u8,
) -> io::Result<Option<(u64, PcHeader)>> {
    let end = start
        .checked_add(len)
        .ok_or_else(|| fail("Go pclntab span overflow"))?;
    if len < 72 {
        return Ok(None);
    }
    // Go 1.20+ pclntab magic, zero pad, instruction quantum, and pointer size.
    let prefix = [0xf1, 0xff, 0xff, 0xff, 0, 0, quantum, 8];
    let mut found = None;
    scan_chunks(file, start, len, 72, |chunk, base| {
        let mut search = 0usize;
        while let Some(position) = find_prefix(chunk, &prefix, search) {
            search = position + 1;
            let Some(bytes) = chunk.get(position..position + 72) else {
                continue;
            };
            let absolute = base + position as u64;
            let Some(remaining) = end.checked_sub(absolute) else {
                continue;
            };
            if let Some(header) = parse_pc_header(bytes, quantum, remaining) {
                found = Some((absolute - start, header));
                return true;
            }
        }
        false
    })?;
    Ok(found)
}

fn parse_pc_header(bytes: &[u8], quantum: u8, pcln_size: u64) -> Option<PcHeader> {
    if bytes.len() != 72 || le_u32(bytes, 0).ok()? != 0xfffffff1 {
        return None;
    }
    if bytes[4] != 0 || bytes[5] != 0 || bytes[6] != quantum || bytes[7] != 8 {
        return None;
    }
    let nfunc = le_u64(bytes, 8).ok()?;
    let funcname_offset = le_u64(bytes, 32).ok()?;
    let cu_offset = le_u64(bytes, 40).ok()?;
    let pcln_offset = le_u64(bytes, 64).ok()?;
    if nfunc == 0
        || funcname_offset < 72
        || funcname_offset >= cu_offset
        || cu_offset > pcln_size
        || pcln_offset >= pcln_size
    {
        return None;
    }
    let functab_len = nfunc.checked_mul(8)?.checked_add(4)?;
    if pcln_offset.checked_add(functab_len)? > pcln_size {
        return None;
    }
    Some(PcHeader {
        nfunc,
        funcname_offset,
        cu_offset,
        pcln_offset,
        functab_len,
    })
}

fn find_functions(
    file: &mut File,
    pcln_offset: u64,
    pcln_size: u64,
    header: &PcHeader,
    text_base: u64,
) -> io::Result<(u64, u64, u64)> {
    let names_start = pcln_offset
        .checked_add(header.funcname_offset)
        .ok_or_else(|| fail("Go funcnametab offset overflow"))?;
    let names_len = header
        .cu_offset
        .checked_sub(header.funcname_offset)
        .ok_or_else(|| fail("Go funcnametab range is reversed"))?;
    let names = [
        b"google3/third_party/jetski/language_server/language_server.setUpTrajectorySaver".as_slice(),
        b"google3/third_party/jetski/cortex/proto_saver/proto_saver.WithEncryptionKey[go.shape.*uint8].func1".as_slice(),
    ];
    let mut found = [None; 2];
    let max_len = names.iter().map(|name| name.len()).max().unwrap_or(0) + 2;
    let names_end = names_start
        .checked_add(names_len)
        .ok_or_else(|| fail("Go funcnametab range overflow"))?;
    scan_chunks(file, names_start, names_len, max_len, |chunk, base| {
        for (index, name) in names.iter().enumerate() {
            if found[index].is_some() {
                continue;
            }
            let mut search = 0usize;
            while let Some(position) = find_prefix(chunk, name, search) {
                search = position + 1;
                let Some(byte) = chunk.get(position + name.len()) else {
                    continue;
                };
                if *byte != 0 {
                    continue;
                }
                let absolute = base + position as u64;
                if absolute >= names_end {
                    continue;
                }
                let leading = if position > 0 {
                    chunk[position - 1] == 0
                } else {
                    absolute == names_start
                };
                if leading {
                    found[index] = Some(absolute - names_start);
                }
            }
        }
        found.iter().all(Option::is_some)
    })?;
    let (setup_name, closure_name) = match (found[0], found[1]) {
        (Some(setup), Some(closure)) => (setup, closure),
        _ => return Err(fail("target Go symbols missing in pclntab")),
    };
    let functab_len = usize::try_from(header.functab_len)
        .map_err(|_| fail("Go functab length overflows usize"))?;
    let functab_offset = pcln_offset
        .checked_add(header.pcln_offset)
        .ok_or_else(|| fail("Go functab offset overflow"))?;
    let mut functab = vec![0; functab_len];
    read_file_at(file, functab_offset, &mut functab)?;
    let nfunc =
        usize::try_from(header.nfunc).map_err(|_| fail("Go function count overflows usize"))?;
    let records_end = pcln_offset
        .checked_add(pcln_size)
        .ok_or_else(|| fail("Go function record span overflow"))?;
    let relative_limit = pcln_size
        .checked_sub(header.pcln_offset)
        .ok_or_else(|| fail("Go functab offset exceeds function table"))?;
    let mut setup = None;
    let mut closure = None;
    // Go stores function records out of order. Reuse one 1 MiB read window.
    let mut window = Vec::new();
    let mut window_start = 0u64;
    for index in 0..nfunc {
        // entryoff locates function code. funcoff locates its funcdata record.
        let entryoff = le_u32(&functab, index * 8)?;
        let funcoff = le_u32(&functab, index * 8 + 4)?;
        if u64::from(funcoff) >= relative_limit {
            return Err(fail("Go function offset outside pclntab"));
        }
        let record = functab_offset
            .checked_add(u64::from(funcoff))
            .ok_or_else(|| fail("Go function record offset overflow"))?;
        if record
            .checked_add(8)
            .ok_or_else(|| fail("Go function record offset overflow"))?
            > records_end
        {
            return Err(fail("Go function record exceeds pclntab"));
        }
        if record < window_start || record + 8 > window_start + window.len() as u64 {
            let fill_len = (1_048_576u64).min(records_end - record) as usize;
            window.resize(fill_len, 0);
            read_file_at(file, record, &mut window)?;
            window_start = record;
        }
        // nameoff indexes funcnametab.
        let nameoff = le_u32(&window, (record - window_start) as usize + 4)?;
        if u64::from(nameoff) == setup_name {
            setup = Some((index, entryoff));
        }
        if u64::from(nameoff) == closure_name {
            closure = Some(entryoff);
        }
        if setup.is_some() && closure.is_some() {
            break;
        }
    }
    let (setup_index, setup_entry) =
        setup.ok_or_else(|| fail("setUpTrajectorySaver entry missing in pclntab"))?;
    let closure_entry =
        closure.ok_or_else(|| fail("WithEncryptionKey closure entry missing in pclntab"))?;
    let next_entry = le_u32(&functab, (setup_index + 1) * 8)?;
    let setup_len = next_entry
        .checked_sub(setup_entry)
        .ok_or_else(|| fail("Go function entry offsets are not monotonic"))?;
    if setup_len == 0 {
        return Err(fail("Go function entry has zero length"));
    }
    let setup_va = text_base
        .checked_add(u64::from(setup_entry))
        .ok_or_else(|| fail("Go setup function address overflow"))?;
    let closure_va = text_base
        .checked_add(u64::from(closure_entry))
        .ok_or_else(|| fail("Go closure address overflow"))?;
    Ok((setup_va, u64::from(setup_len), closure_va))
}

fn decode_arm64_key(code: &[u8], base_va: u64, closure_va: u64) -> Option<u64> {
    // Match ADRP+ADD (key_va), 32-byte SIMD LDP/STP copy, and ADRP+ADD (closure_va).
    if code.len() < 24 {
        return None;
    }
    let decode_pair = |at: usize| -> Option<(u32, u64)> {
        let adrp = le_u32(code, at).ok()?;
        if adrp & 0x9f00_0000 != 0x9000_0000 {
            return None;
        }
        let add = le_u32(code, at.checked_add(4)?).ok()?;
        if add & 0xffc0_0000 != 0x9100_0000 {
            return None;
        }
        let register = adrp & 31;
        if add & 31 != register || ((add >> 5) & 31) != register {
            return None;
        }
        let mut imm = ((adrp >> 29) & 3) as i64 | (((adrp >> 5) & 0x7ffff) as i64) << 2;
        if imm & (1 << 20) != 0 {
            imm -= 1 << 21;
        }
        let addend = i64::from((add >> 10) & 0xfff);
        let pc = base_va.checked_add(at as u64)? as i128;
        let target = (pc & !0xfff) + (imm as i128) * 4096 + (addend as i128);
        if !(0..=u64::MAX as i128).contains(&target) {
            return None;
        }
        Some((register, target as u64))
    };
    for offset in (0..=code.len() - 24).step_by(4) {
        let Some((register, key_va)) = decode_pair(offset) else {
            continue;
        };
        let ldp = le_u32(code, offset + 8).ok()?;
        let stp = le_u32(code, offset + 12).ok()?;
        let ldp_ok = ldp & 0xffc0_0000 == 0xad40_0000
            && (ldp >> 15) & 0x7f == 0
            && (ldp >> 5) & 31 == register;
        if !ldp_ok {
            continue;
        }
        let lanes = (ldp & 31, (ldp >> 10) & 31);
        let stp_ok = stp & 0xffc0_0000 == 0xad00_0000
            && (stp >> 15) & 0x7f == 0
            && stp & 31 == lanes.0
            && (stp >> 10) & 31 == lanes.1;
        if !stp_ok {
            continue;
        }
        let Some((_, closure)) = decode_pair(offset + 16) else {
            continue;
        };
        if closure == closure_va {
            return Some(key_va);
        }
    }
    None
}

fn decode_amd64_key(code: &[u8], base_va: u64, closure_va: u64) -> Option<u64> {
    // Match LEA RDX,[RIP+key_disp], 18-byte XMM14/XMM15 MOVUPS copy, and LEA,[RIP+closure_disp].
    if code.len() < 32 {
        return None;
    }
    let copy = [
        0x44, 0x0f, 0x10, 0x32, 0x44, 0x0f, 0x11, 0x30, 0x44, 0x0f, 0x10, 0x72, 0x10, 0x44, 0x0f,
        0x11, 0x70, 0x10,
    ];
    let target = |instruction_end: u64, displacement: i32| -> Option<u64> {
        let value = base_va as i128 + instruction_end as i128 + displacement as i128;
        (0..=u64::MAX as i128)
            .contains(&value)
            .then_some(value as u64)
    };
    let is_lea = |at: usize| -> bool {
        code.get(at..at + 3).is_some_and(|bytes| {
            matches!(bytes[0], 0x48 | 0x4c) && bytes[1] == 0x8d && bytes[2] & 0xc7 == 0x05
        })
    };
    for offset in 0..=code.len() - 32 {
        if !(code[offset] == 0x48
            && code[offset + 1] == 0x8d
            && code[offset + 2] & 0xc7 == 0x05
            && code[offset + 2] & 0x38 == 0x10)
        {
            continue;
        }
        if code[offset + 7..offset + 25] != copy {
            continue;
        }
        let key_disp = le_u32(code, offset + 3).ok()? as i32;
        let key_va = target((offset + 7) as u64, key_disp)?;
        let closure_at = offset + 25;
        if !is_lea(closure_at) {
            continue;
        }
        let closure_disp = le_u32(code, closure_at + 3).ok()? as i32;
        if target((closure_at + 7) as u64, closure_disp)? == closure_va {
            return Some(key_va);
        }
    }
    None
}

fn scan_chunks(
    file: &mut File,
    start: u64,
    len: u64,
    overlap: usize,
    mut visit: impl FnMut(&[u8], u64) -> bool,
) -> io::Result<()> {
    let end = start
        .checked_add(len)
        .ok_or_else(|| fail("scan range overflow"))?;
    let mut buffer = vec![0; 1_048_576 + overlap];
    let mut carry = 0usize;
    let mut total = 0usize;
    let mut next = start;
    while next < end {
        // Retain overlap so a token split across chunks stays visible.
        if carry > 0 {
            buffer.copy_within(total - carry..total, 0);
        }
        let amount = usize::try_from((end - next).min(1_048_576))
            .map_err(|_| fail("scan length overflows usize"))?;
        read_file_at(file, next, &mut buffer[carry..carry + amount])?;
        total = carry + amount;
        let base = next
            .checked_sub(carry as u64)
            .ok_or_else(|| fail("scan carry offset underflow"))?;
        if visit(&buffer[..total], base) {
            return Ok(());
        }
        next = next
            .checked_add(amount as u64)
            .ok_or_else(|| fail("scan offset overflow"))?;
        carry = overlap.min(total);
    }
    Ok(())
}

fn section_for_va(sections: &[Section], va: u64, len: u64) -> Option<u64> {
    let end = va.checked_add(len)?;
    for &(section_va, offset, size) in sections {
        let section_end = section_va.checked_add(size)?;
        if va >= section_va && end <= section_end {
            return offset.checked_add(va - section_va);
        }
    }
    None
}

fn le_u16(bytes: &[u8], offset: usize) -> io::Result<u16> {
    let end = offset
        .checked_add(2)
        .ok_or_else(|| fail("little-endian u16 offset overflow"))?;
    let slice = bytes
        .get(offset..end)
        .ok_or_else(|| fail("truncated little-endian u16"))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn le_u32(bytes: &[u8], offset: usize) -> io::Result<u32> {
    let end = offset
        .checked_add(4)
        .ok_or_else(|| fail("little-endian u32 offset overflow"))?;
    let slice = bytes
        .get(offset..end)
        .ok_or_else(|| fail("truncated little-endian u32"))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn le_u64(bytes: &[u8], offset: usize) -> io::Result<u64> {
    let end = offset
        .checked_add(8)
        .ok_or_else(|| fail("little-endian u64 offset overflow"))?;
    let slice = bytes
        .get(offset..end)
        .ok_or_else(|| fail("truncated little-endian u64"))?;
    Ok(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn find_prefix(bytes: &[u8], prefix: &[u8], start: usize) -> Option<usize> {
    bytes
        .get(start..)?
        .windows(prefix.len())
        .position(|window| window == prefix)
        .map(|position| position + start)
}

fn nul_text(bytes: &[u8]) -> &str {
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    std::str::from_utf8(&bytes[..end]).unwrap_or("")
}

fn fail(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(output, "{byte:02x}");
    }
    output
}

fn hex_decode_32(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let mut output = [0; 32];
    for (index, slot) in output.iter_mut().enumerate() {
        *slot = u8::from_str_radix(text.get(index * 2..index * 2 + 2)?, 16).ok()?;
    }
    Some(output)
}
