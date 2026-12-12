//! Сквозная проверка перевода на реальном файле с подставным переводчиком.
//!
//! Сеть и ключи не нужны: переводчик возвращает детерминированную строку, по
//! которой видно, что вёрстка не поехала. Запуск:
//! 'cargo test --manifest-path src-tauri\Cargo.toml --test translate_probe -- --nocapture --ignored'

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use marinpdf_lib::error::AppResult;
use marinpdf_lib::ops::translate::{
    self, DocumentTranslationOptions, Progress, TranslationConfig, TranslationResult,
};
use marinpdf_lib::ops::SourceRef;

#[test]
#[ignore = "нужен файл; запускается вручную"]
fn translate_with_a_stub_translator() {
    let Ok(input) = std::env::var("MARINPDF_TRANSLATE_PDF") else {
        println!("Файл не найден — задайте MARINPDF_TRANSLATE_PDF");
        return;
    };
    let output = PathBuf::from(
        std::env::var("MARINPDF_TRANSLATE_OUT")
            .unwrap_or_else(|_| r"D:\marinpdf-verify\stub.pdf".into()),
    );
    let source = SourceRef {
        path: input.clone(),
        pages: std::env::var("MARINPDF_TRANSLATE_PAGES").ok(),
        password: None,
    };
    let options = DocumentTranslationOptions {
        config: TranslationConfig {
            source: "en".into(),
            target: "ru".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let cancel = AtomicBool::new(false);
    let progress = |progress: Progress| {
        println!(
            "  {:?} {}/{} стр. {}",
            progress.phase, progress.done, progress.total, progress.page
        );
    };
    // Переводчик-заглушка: тот же текст в скобках. Длина строки растёт — так
    // видно, что вписывание работает, а ячейки не вылезают за свои границы.
    let translator = |text: &str, config: &TranslationConfig| -> AppResult<TranslationResult> {
        Ok(TranslationResult {
            text: format!("[{text}]"),
            provider: "stub".into(),
            source: config.source.clone(),
            target: config.target.clone(),
            characters: text.chars().count() as u32,
            elapsed_ms: 0,
        })
    };

    let report =
        translate::translate_document_with(&source, &options, &output, &cancel, &progress, &translator, None)
            .expect("перевод");

    println!("Файл: {input}");
    println!("Результат: {}", output.display());
    println!(
        "Переведено абзацев: {}, пропущено: {}, не поместилось: {}, вышло в поля: {}",
        report.translated_blocks, report.skipped_blocks, report.overflow_blocks, report.expanded_blocks
    );
    for note in &report.outcome.notes {
        println!("  заметка: {note}");
    }
    for block in report.blocks.iter().filter(|block| block.overflow || block.skipped) {
        println!(
            "  стр. {}: {:?} → {:?} (причина {:?}, стадия {:?})",
            block.page, block.original, block.translated, block.reason, block.stage
        );
    }
}
