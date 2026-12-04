//! Synthetic protobuf, AES-CTR, and `agy` executable fixtures for statusline tests.
use aes::cipher::{BlockEncrypt, KeyInit};
use aes::Aes256Enc;
use std::fs;
use std::path::Path;

/// Synthetic 32-byte encryption key for fixtures.
pub(crate) const PB_TEST_KEY: &[u8; 32] = b"0123456789abcdef0123456789abcdef";
/// Synthetic wrong 32-byte key for fixtures.
pub(crate) const PB_WRONG_KEY: &[u8; 32] = b"fedcba9876543210fedcba9876543210";
/// Target Go setup symbol name embedded in synthetic executables.
const TEST_SETUP_NAME: &[u8] =
    b"google3/third_party/jetski/language_server/language_server.setUpTrajectorySaver";
/// Target Go closure symbol name embedded in synthetic executables.
const TEST_CLOSURE_NAME: &[u8] = b"google3/third_party/jetski/cortex/proto_saver/proto_saver.WithEncryptionKey[go.shape.*uint8].func1";
/// AMD64 XMM14/XMM15 32-byte unaligned key-copy instruction sequence.
const TEST_AMD64_COPY: [u8; 18] = [
    0x44, 0x0f, 0x10, 0x32, 0x44, 0x0f, 0x11, 0x30, 0x44, 0x0f, 0x10, 0x72, 0x10, 0x44, 0x0f, 0x11,
    0x70, 0x10,
];

fn write_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

/// Appends one protobuf varint field.
pub(crate) fn proto_varint(out: &mut Vec<u8>, field: u64, value: u64) {
    write_varint(out, field << 3);
    write_varint(out, value);
}

/// Appends one length-delimited protobuf field.
pub(crate) fn proto_bytes(out: &mut Vec<u8>, field: u64, value: &[u8]) {
    write_varint(out, (field << 3) | 2);
    write_varint(out, value.len() as u64);
    out.extend_from_slice(value);
}

/// Encodes `(field, unix_ms)` timestamp pairs as protobuf messages.
pub(crate) fn encode_timestamps(timestamps: &[(u64, i64)]) -> Vec<u8> {
    let mut result = Vec::new();
    for &(field, time) in timestamps {
        let mut timestamp = Vec::new();
        proto_varint(&mut timestamp, 1, (time / 1000) as u64);
        proto_varint(&mut timestamp, 2, ((time % 1000) * 1_000_000) as u64);
        proto_bytes(&mut result, field, &timestamp);
    }
    result
}

fn encode_usage_values(
    input: u64,
    output: u64,
    cached: u64,
    thinking: u64,
    response: u64,
) -> Vec<u8> {
    let mut usage = Vec::new();
    proto_varint(&mut usage, 2, input);
    if output > 0 {
        proto_varint(&mut usage, 3, output);
    }
    if cached > 0 {
        proto_varint(&mut usage, 5, cached);
    }
    if thinking > 0 {
        proto_varint(&mut usage, 9, thinking);
    }
    if response > 0 {
        proto_varint(&mut usage, 10, response);
    }
    usage
}

/// Encodes token usage directly or split into thinking and response fields.
pub(crate) fn encode_usage(input: u64, cached: u64, output: u64, fallback: bool) -> Vec<u8> {
    if fallback {
        encode_usage_values(input, 0, cached, 30, output - 30)
    } else {
        encode_usage_values(input, output, cached, 0, 0)
    }
}

/// Encodes usage under the nested retry path (fields 28 -> 2).
pub(crate) fn encode_retry_usage(input: u64, output: u64, cached: u64) -> Vec<u8> {
    let usage = encode_usage_values(input, output, cached, 0, 0);
    let mut retry = Vec::new();
    proto_bytes(&mut retry, 2, &usage);
    let mut metadata = Vec::new();
    proto_bytes(&mut metadata, 28, &retry);
    metadata
}

/// Encodes one synthetic step metadata payload.
pub(crate) fn encode_step(
    finished: i64,
    input: u64,
    cached: u64,
    output: u64,
    fallback: bool,
) -> Vec<u8> {
    let mut result =
        encode_timestamps(&[(1, finished - 3250), (6, finished - 2000), (7, finished)]);
    proto_bytes(
        &mut result,
        9,
        &encode_usage(input, cached, output, fallback),
    );
    result
}

/// Encodes a running tool-step metadata payload with created timestamp (field `1`) and tool name (field `4 -> 2`).
pub(crate) fn encode_tool_step(created: i64, name: &str) -> Vec<u8> {
    let mut result = encode_timestamps(&[(1, created)]);
    let mut tool = Vec::new();
    proto_bytes(&mut tool, 2, name.as_bytes());
    proto_bytes(&mut result, 4, &tool);
    result
}

/// Encodes one synthetic context breakdown generator payload.
pub(crate) fn encode_gen_metadata(
    estimated_tokens_used: u64,
    max_context_tokens: u64,
    entries: &[(Option<u64>, u64)],
    padding_len: usize,
) -> Vec<u8> {
    let mut breakdown = Vec::new();
    for &(category, tokens) in entries {
        let mut entry = Vec::new();
        if let Some(category) = category {
            proto_varint(&mut entry, 2, category);
        }
        proto_varint(&mut entry, 4, tokens);
        proto_bytes(&mut breakdown, 1, &entry);
    }
    let mut context = Vec::new();
    proto_varint(&mut context, 1, estimated_tokens_used);
    proto_varint(&mut context, 4, max_context_tokens);
    proto_bytes(&mut context, 3, &breakdown);
    let mut chat_start = Vec::new();
    proto_bytes(&mut chat_start, 10, &context);
    let mut chat_model = Vec::new();
    proto_varint(&mut chat_model, 1, 42);
    if padding_len > 0 {
        proto_bytes(&mut chat_model, 2, &vec![b'p'; padding_len]);
    }
    proto_bytes(&mut chat_model, 9, &chat_start);
    let mut top = Vec::new();
    proto_bytes(&mut top, 1, &chat_model);
    top
}

/// Encodes one synthetic `.pb` step message.
pub(crate) fn encode_pb_step(
    step_type: u64,
    status: u64,
    metadata_spans: &[&[u8]],
    extras: &[(u64, &[u8])],
) -> Vec<u8> {
    let mut step = Vec::new();
    proto_varint(&mut step, 1, step_type);
    for metadata in metadata_spans {
        proto_bytes(&mut step, 5, metadata);
    }
    for &(field, payload) in extras {
        proto_bytes(&mut step, field, payload);
    }
    proto_varint(&mut step, 4, status);
    step
}

/// Encodes one synthetic `.pb` trajectory message.
pub(crate) fn encode_trajectory(steps: &[&[u8]], generators: &[&[u8]]) -> Vec<u8> {
    let mut trajectory = Vec::new();
    proto_bytes(&mut trajectory, 1, b"pb-fixture");
    for step in steps {
        proto_bytes(&mut trajectory, 2, step);
    }
    for generator in generators {
        proto_bytes(&mut trajectory, 3, generator);
    }
    trajectory
}

/// Builds one plaintext synthetic trajectory with one completed step.
pub(crate) fn sample_pb_plaintext(finished: i64) -> Vec<u8> {
    let metadata = encode_step(finished, 100, 900, 100, false);
    let step = encode_pb_step(15, 3, &[&metadata], &[]);
    let generator = encode_gen_metadata(150_000, 512_000, &[(Some(7), 150_000)], 0);
    encode_trajectory(&[&step], &[&generator])
}

fn aes_block(cipher: &Aes256Enc, nonce: &[u8; 12], counter: u32) -> [u8; 16] {
    let mut block = aes::Block::default();
    block[..12].copy_from_slice(nonce);
    block[12..].copy_from_slice(&counter.to_be_bytes());
    cipher.encrypt_block(&mut block);
    let mut output = [0; 16];
    output.copy_from_slice(&block);
    output
}

fn aes_test_block(key: &[u8; 32], nonce: &[u8; 12], counter: u32) -> [u8; 16] {
    let cipher = Aes256Enc::new_from_slice(key).unwrap();
    aes_block(&cipher, nonce, counter)
}

fn xor_aes_ctr(key: &[u8; 32], nonce: &[u8; 12], bytes: &mut [u8]) {
    let cipher = Aes256Enc::new_from_slice(key).unwrap();
    let mut stream = [0; 16];
    for (index, byte) in bytes.iter_mut().enumerate() {
        let position = index as u64;
        if position.is_multiple_of(16) {
            let block_index = u32::try_from(position / 16).unwrap();
            stream = aes_block(&cipher, nonce, 2u32 + block_index);
        }
        *byte ^= stream[(position % 16) as usize];
    }
}

/// Encrypts plaintext as 12-byte nonce || AES-256-CTR (counter 2+) || 16-byte zero tag.
pub(crate) fn encrypt_pb(key: &[u8; 32], plaintext: &[u8]) -> Vec<u8> {
    let nonce = [0x42; 12];
    let mut ciphertext = plaintext.to_vec();
    xor_aes_ctr(key, &nonce, &mut ciphertext);
    let mut output = nonce.to_vec();
    output.extend_from_slice(&ciphertext);
    output.extend_from_slice(&[0; 16]);
    output
}

/// Builds an empty encrypted trajectory, optionally with an invalid tag.
pub(crate) fn empty_encrypted_pb(key: &[u8; 32], valid: bool) -> Vec<u8> {
    let nonce = [0x42; 12];
    let mut tag = aes_test_block(key, &nonce, 1);
    if !valid {
        tag[0] ^= 1;
    }
    let mut output = nonce.to_vec();
    output.extend_from_slice(&tag);
    output
}

fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn append_u32(bytes: &mut Vec<u8>, value: u32) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

fn write_bytes(bytes: &mut Vec<u8>, offset: usize, value: &[u8]) {
    let end = offset + value.len();
    if bytes.len() < end {
        bytes.resize(end, 0);
    }
    bytes[offset..end].copy_from_slice(value);
}

fn align_up(value: usize, alignment: usize) -> usize {
    value.div_ceil(alignment) * alignment
}

fn build_test_pclntab(quantum: u8) -> Vec<u8> {
    let setup_entry = 0u32;
    let closure_entry = 0x800u32;
    let decoy_entry = 0xc00u32;
    let end_entry = 0x1000u32;
    let mut names = vec![0];
    let setup_name = names.len() as u32;
    names.extend_from_slice(TEST_SETUP_NAME);
    names.push(0);
    let closure_name = names.len() as u32;
    names.extend_from_slice(TEST_CLOSURE_NAME);
    names.push(0);
    let funcname_offset = 72usize;
    let cu_offset = funcname_offset + names.len();
    let filetab_offset = cu_offset + 1;
    let pctab_offset = filetab_offset + 1;
    let pcln_offset = pctab_offset + 1;
    let nfunc = 3usize;
    let functab_len = nfunc * 8 + 4;
    let record_len = 44usize;
    let total_len = pcln_offset + functab_len + record_len * nfunc;
    let mut bytes = vec![0; total_len];
    put_u32(&mut bytes, 0, 0xfffffff1);
    bytes[6] = quantum;
    bytes[7] = 8;
    put_u64(&mut bytes, 8, nfunc as u64);
    put_u64(&mut bytes, 16, 1);
    put_u64(&mut bytes, 32, funcname_offset as u64);
    put_u64(&mut bytes, 40, cu_offset as u64);
    put_u64(&mut bytes, 48, filetab_offset as u64);
    put_u64(&mut bytes, 56, pctab_offset as u64);
    put_u64(&mut bytes, 64, pcln_offset as u64);
    bytes[funcname_offset..funcname_offset + names.len()].copy_from_slice(&names);
    put_u32(&mut bytes, pcln_offset, setup_entry);
    put_u32(&mut bytes, pcln_offset + 4, functab_len as u32);
    put_u32(&mut bytes, pcln_offset + 8, closure_entry);
    put_u32(
        &mut bytes,
        pcln_offset + 12,
        (functab_len + record_len) as u32,
    );
    put_u32(&mut bytes, pcln_offset + 16, decoy_entry);
    put_u32(
        &mut bytes,
        pcln_offset + 20,
        (functab_len + record_len * 2) as u32,
    );
    put_u32(&mut bytes, pcln_offset + 24, end_entry);
    let setup_record = pcln_offset + functab_len;
    put_u32(&mut bytes, setup_record, setup_entry);
    put_u32(&mut bytes, setup_record + 4, setup_name);
    let closure_record = setup_record + record_len;
    put_u32(&mut bytes, closure_record, closure_entry);
    put_u32(&mut bytes, closure_record + 4, closure_name);
    let decoy_record = closure_record + record_len;
    put_u32(&mut bytes, decoy_record, decoy_entry);
    put_u32(&mut bytes, decoy_record + 4, 0);
    bytes
}

fn arm64_adrp(register: u32, instruction_va: u64, target: u64) -> u32 {
    let displacement = ((target & !0xfff) as i128 - (instruction_va & !0xfff) as i128) >> 12;
    let bits = displacement as u64 & 0x1f_ffff;
    0x9000_0000 | (((bits & 3) as u32) << 29) | ((((bits >> 2) & 0x7ffff) as u32) << 5) | register
}

fn arm64_add(register: u32, target: u64) -> u32 {
    let immediate = (target & 0xfff) as u32;
    0x9100_0000 | (immediate << 10) | (register << 5) | register
}

fn arm64_pair(load: bool, first: u32, second: u32, register: u32) -> u32 {
    let opcode = if load { 0xad40_0000 } else { 0xad00_0000 };
    opcode | (second << 10) | (register << 5) | first
}

fn arm64_copy_code(setup_va: u64, key_va: u64, closure_va: u64) -> Vec<u8> {
    let mut code = Vec::new();
    append_u32(&mut code, arm64_adrp(8, setup_va, key_va));
    append_u32(&mut code, arm64_add(8, key_va));
    append_u32(&mut code, arm64_pair(true, 0, 1, 8));
    append_u32(&mut code, arm64_pair(false, 0, 1, 9));
    append_u32(&mut code, arm64_adrp(9, setup_va + 16, closure_va));
    append_u32(&mut code, arm64_add(9, closure_va));
    code
}

fn amd64_lea(instruction_va: u64, target: u64, prefix: u8, modrm: u8) -> [u8; 7] {
    let displacement = target as i128 - (instruction_va as i128 + 7);
    let displacement = i32::try_from(displacement).unwrap();
    let mut instruction = [prefix, 0x8d, modrm, 0, 0, 0, 0];
    instruction[3..].copy_from_slice(&displacement.to_le_bytes());
    instruction
}

fn amd64_copy_code(setup_va: u64, key_va: u64, closure_va: u64) -> Vec<u8> {
    let mut code = Vec::new();
    code.extend_from_slice(&amd64_lea(setup_va, key_va, 0x48, 0x15));
    code.extend_from_slice(&TEST_AMD64_COPY);
    code.extend_from_slice(&amd64_lea(setup_va + 25, closure_va, 0x4c, 0x05));
    code
}

fn macho_section(
    section: &[u8],
    segment: &[u8],
    address: u64,
    size: u64,
    offset: u32,
    flags: u32,
) -> [u8; 80] {
    let mut raw = [0; 80];
    raw[..section.len().min(16)].copy_from_slice(&section[..section.len().min(16)]);
    raw[16..16 + segment.len().min(16)].copy_from_slice(&segment[..segment.len().min(16)]);
    put_u64(&mut raw, 32, address);
    put_u64(&mut raw, 40, size);
    put_u32(&mut raw, 48, offset);
    put_u32(&mut raw, 64, flags);
    raw
}

fn build_macho_test_binary(bad_closure: bool) -> Vec<u8> {
    let text_va = 0x1_0000_1000u64;
    let pcln_va = 0x1_0000_2000u64;
    let rodata_va = 0x1_0000_3000u64;
    let text_offset = 0x200usize;
    let pcln_offset = 0x1200usize;
    let rodata_offset = 0x1600usize;
    let key_va = rodata_va + 64;
    let closure_va = text_va + 0x800 + if bad_closure { 8 } else { 0 };
    let pcln = build_test_pclntab(4);
    let code = arm64_copy_code(text_va, key_va, closure_va);
    let command_size = 72 + 3 * 80;
    let mut bytes = vec![0; 32 + command_size];
    put_u32(&mut bytes, 0, 0xfeedfacf);
    put_u32(&mut bytes, 4, 0x0100_000c);
    put_u32(&mut bytes, 12, 2);
    put_u32(&mut bytes, 16, 1);
    put_u32(&mut bytes, 20, command_size as u32);
    let command = 32;
    put_u32(&mut bytes, command, 0x19);
    put_u32(&mut bytes, command + 4, command_size as u32);
    bytes[command + 8..command + 14].copy_from_slice(b"__TEXT");
    put_u32(&mut bytes, command + 64, 3);
    let sections = [
        macho_section(
            b"__text",
            b"__TEXT",
            text_va,
            0x1000,
            text_offset as u32,
            0x8000_0000,
        ),
        macho_section(
            b"__lrodata_gopcln",
            b"__TEXT",
            pcln_va,
            pcln.len() as u64,
            pcln_offset as u32,
            0,
        ),
        macho_section(
            b"__rodata",
            b"__TEXT",
            rodata_va,
            0x100,
            rodata_offset as u32,
            0,
        ),
    ];
    for (index, section) in sections.iter().enumerate() {
        write_bytes(&mut bytes, command + 72 + index * 80, section);
    }
    write_bytes(&mut bytes, text_offset, &code);
    write_bytes(&mut bytes, pcln_offset, &pcln);
    write_bytes(&mut bytes, rodata_offset + 64, PB_TEST_KEY);
    bytes.resize(rodata_offset + 0x100, 0);
    bytes
}

fn pe_section(name: &[u8], virtual_address: u32, size: u32, offset: u32, flags: u32) -> [u8; 40] {
    let mut raw = [0; 40];
    raw[..name.len().min(8)].copy_from_slice(&name[..name.len().min(8)]);
    put_u32(&mut raw, 8, size);
    put_u32(&mut raw, 12, virtual_address);
    put_u32(&mut raw, 16, size);
    put_u32(&mut raw, 20, offset);
    put_u32(&mut raw, 36, flags);
    raw
}

fn build_pe_test_binary(bad_closure: bool) -> Vec<u8> {
    let image_base = 0x1_4000_0000u64;
    let text_va = image_base + 0x1000;
    let rdata_va = image_base + 0x2000;
    let text_offset = 0x200usize;
    let rdata_offset = 0x1200usize;
    let pcln = build_test_pclntab(1);
    let pcln_start = 96usize;
    let key_relative = align_up(pcln_start + pcln.len() + 4, 64);
    let key_va = rdata_va + key_relative as u64;
    let closure_va = if bad_closure {
        rdata_va + 16
    } else {
        text_va + 0x800
    };
    let code = amd64_copy_code(text_va, key_va, closure_va);
    let pe_offset = 0x80usize;
    let optional_len = 0xf0usize;
    let table_offset = pe_offset + 24 + optional_len;
    let mut bytes = vec![0; table_offset + 80];
    bytes[0..2].copy_from_slice(b"MZ");
    put_u32(&mut bytes, 60, pe_offset as u32);
    bytes[pe_offset..pe_offset + 4].copy_from_slice(b"PE\0\0");
    put_u16(&mut bytes, pe_offset + 4, 0x8664);
    put_u16(&mut bytes, pe_offset + 6, 2);
    put_u16(&mut bytes, pe_offset + 20, optional_len as u16);
    let optional = pe_offset + 24;
    put_u16(&mut bytes, optional, 0x20b);
    put_u64(&mut bytes, optional + 24, image_base);
    let sections = [
        pe_section(b".text", 0x1000, 0x1000, text_offset as u32, 0x6000_0020),
        pe_section(b".rdata", 0x2000, 0x1000, rdata_offset as u32, 0x4000_0040),
    ];
    for (index, section) in sections.iter().enumerate() {
        write_bytes(&mut bytes, table_offset + index * 40, section);
    }
    write_bytes(&mut bytes, text_offset, &code);
    write_bytes(
        &mut bytes,
        rdata_offset,
        &[
            0xf1, 0xff, 0xff, 0xff, 0xf1, 0xff, 0xff, 0xff, 0xf1, 0xff, 0xff, 0xff, 0xf1, 0xff,
            0xff, 0xff,
        ],
    );
    write_bytes(
        &mut bytes,
        rdata_offset + 16,
        &[0xf1, 0xff, 0xff, 0xff, 0, 0, 1, 8],
    );
    write_bytes(&mut bytes, rdata_offset + pcln_start, &pcln);
    write_bytes(&mut bytes, rdata_offset + key_relative, PB_TEST_KEY);
    bytes.resize(rdata_offset + 0x1000, 0);
    bytes
}

fn elf_sh_name(strings: &[u8], name: &[u8]) -> u32 {
    strings
        .windows(name.len())
        .position(|window| window == name)
        .unwrap() as u32
}

fn elf_section_header(
    name: u32,
    section_type: u32,
    flags: u64,
    address: u64,
    offset: u64,
    size: u64,
    entry_size: u64,
) -> [u8; 64] {
    let mut raw = [0; 64];
    put_u32(&mut raw, 0, name);
    put_u32(&mut raw, 4, section_type);
    put_u64(&mut raw, 8, flags);
    put_u64(&mut raw, 16, address);
    put_u64(&mut raw, 24, offset);
    put_u64(&mut raw, 32, size);
    put_u64(&mut raw, 56, entry_size);
    raw
}

fn build_elf_test_binary(bad_closure: bool, large_rela: bool) -> Vec<u8> {
    let strings = b"\0.text\0.lrodata\0.rodata\0.go.module\0.rela.dyn\0.shstrtab\0";
    let pcln = build_test_pclntab(1);
    let text_addr = 0x40_0000u64;
    let lrodata_addr = 0x40_1000u64;
    let rodata_addr = 0x40_2000u64;
    let module_addr = 0x40_3000u64;
    let rela_addr = 0x40_4000u64;
    let text_offset = 0x100usize;
    let lrodata_offset = 0x1100usize;
    let rodata_offset = 0x1500usize;
    let module_offset = 0x1600usize;
    let rela_offset = 0x1700usize;
    let entry_len = 24usize;
    let target_index = if large_rela {
        1_048_576 / entry_len + 2
    } else {
        3
    };
    let rela_size = (target_index + 1) * entry_len;
    let strings_offset = rela_offset + rela_size;
    let section_count = 7usize;
    let section_offset = align_up(strings_offset + strings.len(), 8);
    let file_len = section_offset + section_count * 64;
    let text_base = text_addr + 0x80;
    let closure_va = if bad_closure {
        rodata_addr + 16
    } else {
        text_base + 0x800
    };
    let code = amd64_copy_code(text_base, rodata_addr, closure_va);
    let mut bytes = vec![0; file_len];
    bytes[0..4].copy_from_slice(b"\x7fELF");
    bytes[4] = 2;
    bytes[5] = 1;
    bytes[6] = 1;
    put_u16(&mut bytes, 16, 3);
    put_u16(&mut bytes, 18, 62);
    put_u32(&mut bytes, 20, 1);
    put_u64(&mut bytes, 40, section_offset as u64);
    put_u16(&mut bytes, 52, 64);
    put_u16(&mut bytes, 58, 64);
    put_u16(&mut bytes, 60, section_count as u16);
    put_u16(&mut bytes, 62, 6);
    write_bytes(&mut bytes, text_offset + 0x80, &code);
    write_bytes(&mut bytes, lrodata_offset, &pcln);
    write_bytes(&mut bytes, rodata_offset, PB_TEST_KEY);
    let pcln_offset = u64::from_le_bytes(pcln[64..72].try_into().unwrap());
    let mut relocations = vec![
        (0usize, module_addr, lrodata_addr),
        (1, module_addr + 8, lrodata_addr + 72),
        (2, module_addr + 160, lrodata_addr + pcln_offset),
        (target_index, module_addr + 176, text_base),
    ];
    if large_rela {
        relocations.push((1_048_576 / entry_len, 0xdead, 0));
    }
    let mut relocation_bytes = vec![0u8; rela_size];
    for (index, offset, addend) in relocations {
        let at = index * entry_len;
        relocation_bytes[at..at + 8].copy_from_slice(&offset.to_le_bytes());
        relocation_bytes[at + 8..at + 16].copy_from_slice(&8u64.to_le_bytes());
        relocation_bytes[at + 16..at + 24].copy_from_slice(&addend.to_le_bytes());
    }
    write_bytes(&mut bytes, rela_offset, &relocation_bytes);
    write_bytes(&mut bytes, strings_offset, strings);
    let headers = [
        elf_section_header(0, 0, 0, 0, 0, 0, 0),
        elf_section_header(
            elf_sh_name(strings, b".text\0"),
            1,
            0x6,
            text_addr,
            text_offset as u64,
            0x1000,
            0,
        ),
        elf_section_header(
            elf_sh_name(strings, b".lrodata\0"),
            1,
            0x2,
            lrodata_addr,
            lrodata_offset as u64,
            align_up(pcln.len(), 0x100) as u64,
            0,
        ),
        elf_section_header(
            elf_sh_name(strings, b".rodata\0"),
            1,
            0x2,
            rodata_addr,
            rodata_offset as u64,
            0x100,
            0,
        ),
        elf_section_header(
            elf_sh_name(strings, b".go.module\0"),
            1,
            0x2,
            module_addr,
            module_offset as u64,
            184,
            0,
        ),
        elf_section_header(
            elf_sh_name(strings, b".rela.dyn\0"),
            4,
            0x2,
            rela_addr,
            rela_offset as u64,
            rela_size as u64,
            24,
        ),
        elf_section_header(
            elf_sh_name(strings, b".shstrtab\0"),
            3,
            0,
            0,
            strings_offset as u64,
            strings.len() as u64,
            0,
        ),
    ];
    for (index, header) in headers.iter().enumerate() {
        write_bytes(&mut bytes, section_offset + index * 64, header);
    }
    bytes
}

/// Executable container format for synthetic key-extraction test files.
#[derive(Clone, Copy)]
pub(crate) enum Container {
    /// Apple Mach-O ARM64 container.
    Macho,
    /// Microsoft PE32+ AMD64 container.
    Pe,
    /// ELF64 PIE AMD64 container.
    Elf,
}

/// Corruption flags for synthetic key extraction tests.
#[derive(Clone, Copy, Default)]
pub(crate) struct Corruptions {
    /// Points the `WithEncryptionKey` closure reference in the synthetic code at an unexpected address so key extraction rejects it.
    pub(crate) bad_closure: bool,
    /// Places the text-base relocation after the first 1 MiB of `.rela.dyn`.
    pub(crate) large_rela: bool,
}

/// Builds synthetic `agy` executable bytes for `container`.
pub(crate) fn container_bytes(container: Container) -> Vec<u8> {
    match container {
        Container::Macho => build_macho_test_binary(false),
        Container::Pe => build_pe_test_binary(false),
        Container::Elf => build_elf_test_binary(false, false),
    }
}

/// Writes executable bytes and marks them executable on Unix.
pub(crate) fn write_test_binary_bytes(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// Writes a synthetic `agy` executable with optional corruptions.
pub(crate) fn write_test_binary(path: &Path, container: Container, corruptions: Corruptions) {
    let bytes = match container {
        Container::Macho => build_macho_test_binary(corruptions.bad_closure),
        Container::Pe => build_pe_test_binary(corruptions.bad_closure),
        Container::Elf => build_elf_test_binary(corruptions.bad_closure, corruptions.large_rela),
    };
    write_test_binary_bytes(path, &bytes);
}
