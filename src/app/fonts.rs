use crate::tr;
use eframe::egui;
use std::sync::Arc;

pub fn setup_fonts(ctx: &egui::Context) {
    crate::ui::theme::install(ctx);

    let mut fonts = egui::FontDefinitions::default();

    if let Some((name, data, family)) = load_chinese_font() {
        println!(
            "✅ {}",
            tr!("使用系统字体: {}", "Using system font: {}", family)
        );
        fonts.font_data.insert(name.clone(), data);

        // 添加为备选字体，不覆盖默认英文字体
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .push(name.clone());
        fonts
            .families
            .entry(egui::FontFamily::Monospace)
            .or_default()
            .push(name);
    } else {
        println!(
            "{}",
            tr!(
                "⚠️ 未找到支持简体中文的系统字体，中文可能无法显示\n\
                 💡 请安装 Noto Sans CJK SC、思源黑体或平台自带的中文字体",
                "⚠️ No Simplified-Chinese-capable system font found; CJK text may not render\n\
                 💡 Install Noto Sans CJK SC, Source Han Sans SC, or a system CJK font"
            )
        );
    }

    ctx.set_fonts(fonts);
}

fn load_chinese_font() -> Option<(String, Arc<egui::FontData>, String)> {
    let mut database = fontdb::Database::new();
    database.load_system_fonts();

    let face = database
        .faces()
        .filter(|face| face_supports_chinese(&database, face.id))
        .min_by_key(|face| face_preference_key(face))?;
    let face_id = face.id;
    let family = selected_family_name(face);
    let (bytes, index) = database.with_face_data(face_id, |data, index| (data.to_vec(), index))?;

    let mut font_data = egui::FontData::from_owned(bytes);
    // A TTC/OTC can contain region-specific faces. Preserve the exact face
    // selected by fontdb instead of silently using collection index zero.
    font_data.index = index;

    Some((
        "system_chinese_font".to_owned(),
        Arc::new(font_data),
        family,
    ))
}

const CHINESE_GLYPH_PROBES: &[char] = &['中', '文', '采', '集', '调', '试', '变', '量', '烧', '录'];

#[cfg(target_os = "windows")]
const PREFERRED_CHINESE_FAMILIES: &[&str] = &[
    "Microsoft YaHei UI",
    "Microsoft YaHei",
    "DengXian",
    "SimHei",
    "SimSun",
    "Noto Sans CJK SC",
    "Noto Sans SC",
    "Source Han Sans SC",
];

#[cfg(target_os = "macos")]
const PREFERRED_CHINESE_FAMILIES: &[&str] = &[
    "PingFang SC",
    "Hiragino Sans GB",
    "Heiti SC",
    "Songti SC",
    "Noto Sans CJK SC",
    "Noto Sans SC",
    "Source Han Sans SC",
];

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
const PREFERRED_CHINESE_FAMILIES: &[&str] = &[
    "Noto Sans CJK SC",
    "Noto Sans SC",
    "Source Han Sans SC",
    "WenQuanYi Micro Hei",
    "Droid Sans Fallback",
    "AR PL UMing CN",
    "Microsoft YaHei",
    "PingFang SC",
];

fn face_supports_chinese(database: &fontdb::Database, id: fontdb::ID) -> bool {
    database
        .with_face_data(id, |data, index| {
            ttf_parser::Face::parse(data, index).is_ok_and(|face| {
                CHINESE_GLYPH_PROBES
                    .iter()
                    .all(|character| face.glyph_index(*character).is_some())
            })
        })
        .unwrap_or(false)
}

fn family_preference_rank(face: &fontdb::FaceInfo) -> usize {
    PREFERRED_CHINESE_FAMILIES
        .iter()
        .position(|preferred| {
            face.families
                .iter()
                .any(|(family, _)| family.eq_ignore_ascii_case(preferred))
        })
        .unwrap_or(PREFERRED_CHINESE_FAMILIES.len())
}

fn face_preference_key(face: &fontdb::FaceInfo) -> (usize, u8, u16, bool) {
    let normal_style = u8::from(face.style != fontdb::Style::Normal);
    (
        family_preference_rank(face),
        normal_style,
        face.weight.0.abs_diff(fontdb::Weight::NORMAL.0),
        face.monospaced,
    )
}

fn selected_family_name(face: &fontdb::FaceInfo) -> String {
    PREFERRED_CHINESE_FAMILIES
        .iter()
        .find_map(|preferred| {
            face.families
                .iter()
                .find(|(family, _)| family.eq_ignore_ascii_case(preferred))
                .map(|(family, _)| family.clone())
        })
        .or_else(|| face.families.first().map(|(family, _)| family.clone()))
        .unwrap_or_else(|| face.post_script_name.clone())
}

#[cfg(test)]
mod font_tests {
    use super::{PREFERRED_CHINESE_FAMILIES, family_preference_rank};

    fn face_with_families(names: &[&str]) -> fontdb::FaceInfo {
        fontdb::FaceInfo {
            id: fontdb::ID::dummy(),
            source: fontdb::Source::Binary(std::sync::Arc::new(Vec::<u8>::new())),
            index: 0,
            families: names
                .iter()
                .map(|name| ((*name).to_owned(), fontdb::Language::English_UnitedStates))
                .collect(),
            post_script_name: String::new(),
            style: fontdb::Style::Normal,
            weight: fontdb::Weight::NORMAL,
            stretch: fontdb::Stretch::Normal,
            monospaced: false,
        }
    }

    #[test]
    fn prefers_platform_chinese_families_case_insensitively() {
        let preferred = PREFERRED_CHINESE_FAMILIES[0];
        let face = face_with_families(&[&preferred.to_ascii_lowercase()]);
        assert_eq!(family_preference_rank(&face), 0);

        let fallback = face_with_families(&["Unlisted CJK Font"]);
        assert_eq!(
            family_preference_rank(&fallback),
            PREFERRED_CHINESE_FAMILIES.len()
        );
    }
}
