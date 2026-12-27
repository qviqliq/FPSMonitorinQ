//! Вшивает `assets/icon.ico` в exe, чтобы значок видел Проводник.
//!
//! Обычно для этого нужна отдельная программа windres, но файл с ресурсами устроен
//! просто: таблица из трёх уровней (вид → номер → язык) и сами картинки следом.

use std::path::PathBuf;
use std::{env, fs};

const ICON: u32 = 3;
const ICON_GROUP: u32 = 14;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    let ico = fs::read("assets/icon.ico").expect("нет файла assets/icon.ico");
    let object = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("icon.o");
    fs::write(&object, object_file(&ico)).unwrap();
    println!("cargo:rustc-link-arg-bins={}", object.display());
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}

fn object_file(ico: &[u8]) -> Vec<u8> {
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    // Оглавление набора: как в .ico, только вместо смещения картинки её номер.
    let mut group = ico[..6].to_vec();
    let mut resources = Vec::new();
    for i in 0..count {
        let entry = &ico[6 + 16 * i..][..16];
        let (size, at) = (u32_at(entry, 8) as usize, u32_at(entry, 12) as usize);
        group.extend(&entry[..12]);
        group.extend((i as u16 + 1).to_le_bytes());
        resources.push(ico[at..at + size].to_vec());
    }
    resources.push(group);

    let (section, relocations) = resource_section(&resources);
    let mut out = Vec::new();
    let raw = 20 + 40;
    let after = raw + section.len();
    // Заголовок файла: x86-64, один раздел, один символ.
    out.extend(0x8664u16.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    for v in [0, (after + 10 * relocations.len()) as u32, 1, 0] {
        out.extend(v.to_le_bytes());
    }
    // Заголовок раздела: данные только для чтения, выравнивание 4.
    out.extend(b".rsrc\0\0\0");
    for v in [0, 0, section.len() as u32, raw as u32, after as u32, 0, relocations.len() as u32, 0x4030_0040] {
        out.extend(v.to_le_bytes());
    }
    out.extend(section);
    // Компоновщик подставит сюда настоящие адреса картинок.
    for at in relocations {
        out.extend(at.to_le_bytes());
        out.extend(0u32.to_le_bytes());
        out.extend(3u16.to_le_bytes()); // IMAGE_REL_AMD64_ADDR32NB
    }
    out.extend(b".rsrc\0\0\0");
    out.extend([0, 0, 0, 0, 1, 0, 0, 0, 3, 0]);
    out.extend(4u32.to_le_bytes());
    out
}

/// Последний ресурс — оглавление набора, остальные — картинки с номерами от единицы.
fn resource_section(resources: &[Vec<u8>]) -> (Vec<u8>, Vec<u32>) {
    const DIR: usize = 16;
    const ENTRY: usize = 8;
    const LEAF: usize = 16;
    let n = resources.len();
    let icons = n - 1;
    let icon_names = DIR + 2 * ENTRY;
    let group_names = icon_names + DIR + icons * ENTRY;
    let languages = group_names + DIR + ENTRY;
    let leaves = languages + n * (DIR + ENTRY);
    let mut data_at = leaves + n * LEAF;

    let mut out = Vec::new();
    let directory = |out: &mut Vec<u8>, entries: &[(u32, usize, bool)]| {
        out.extend([0; 12]);
        out.extend(0u16.to_le_bytes());
        out.extend((entries.len() as u16).to_le_bytes());
        for &(id, at, is_directory) in entries {
            out.extend(id.to_le_bytes());
            out.extend((at as u32 | (is_directory as u32) << 31).to_le_bytes());
        }
    };
    let language = |i: usize| languages + i * (DIR + ENTRY);
    directory(&mut out, &[(ICON, icon_names, true), (ICON_GROUP, group_names, true)]);
    directory(&mut out, &(0..icons).map(|i| (i as u32 + 1, language(i), true)).collect::<Vec<_>>());
    directory(&mut out, &[(1, language(icons), true)]);
    for i in 0..n {
        directory(&mut out, &[(0, leaves + i * LEAF, false)]);
    }
    let mut relocations = Vec::new();
    for r in resources {
        relocations.push(out.len() as u32);
        for v in [data_at as u32, r.len() as u32, 0, 0] {
            out.extend(v.to_le_bytes());
        }
        data_at += r.len().next_multiple_of(4);
    }
    for r in resources {
        out.extend(r);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    (out, relocations)
}