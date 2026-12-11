//! Защита документов: шифрование, снятие защиты, права доступа, видимая
//! подпись.
//!
//! ## Почему `lopdf`, а не qpdf
//!
//! Обычный способ шифровать PDF из Rust — биндинги к qpdf, а это сборка C++ из
//! исходников, отдельный набор системных зависимостей и лицензия Apache-2.0
//! поверх проекта. С версии 0.44 в `lopdf` есть полноценная реализация всех
//! стандартных обработчиков безопасности, включая AES-256 (ревизия 6,
//! спецификация PDF 2.0), причём и на запись, и на чтение. Внешние зависимости
//! не нужны вовсе.
//!
//! ## Важный порядок операций
//!
//! Ключ шифрования каждого объекта в PDF выводится из его номера. Поэтому
//! перенумерация, сжатие потоков и удаление мусора обязаны произойти **до**
//! шифрования — иначе объекты окажутся зашифрованы под одними номерами, а
//! записаны под другими, и файл не откроется ни в одной программе.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use lopdf::encryption::crypt_filters::{
    Aes128CryptFilter, Aes256CryptFilter, CryptFilter, Rc4CryptFilter,
};
use lopdf::{Document, EncryptionState, EncryptionVersion, ObjectId, Permissions};
use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::ops::{OpOutcome, SourceRef, Timer};
use crate::pdfdoc;

// ---------------------------------------------------------------------------
// Права доступа
// ---------------------------------------------------------------------------

/// Что разрешено делать с документом тому, кто открыл его пользовательским
/// паролем. Значения по умолчанию — «всё можно», интерфейс снимает галочки с
/// того, что нужно запретить.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionOptions {
    #[serde(default = "yes")]
    pub allow_print: bool,
    #[serde(default = "yes")]
    pub allow_high_quality_print: bool,
    #[serde(default = "yes")]
    pub allow_copy: bool,
    #[serde(default = "yes")]
    pub allow_modify: bool,
    #[serde(default = "yes")]
    pub allow_annotate: bool,
    #[serde(default = "yes")]
    pub allow_fill_forms: bool,
    #[serde(default = "yes")]
    pub allow_assemble: bool,
}

fn yes() -> bool {
    true
}

impl Default for PermissionOptions {
    fn default() -> Self {
        PermissionOptions {
            allow_print: true,
            allow_high_quality_print: true,
            allow_copy: true,
            allow_modify: true,
            allow_annotate: true,
            allow_fill_forms: true,
            allow_assemble: true,
        }
    }
}

impl PermissionOptions {
    fn to_flags(&self) -> Permissions {
        // Бит доступности для вспомогательных технологий спецификация PDF 2.0
        // требует держать взведённым всегда — снятие лишь ломает совместимость
        // со старыми программами, никого при этом не ограничивая.
        let mut flags = Permissions::COPYABLE_FOR_ACCESSIBILITY;
        if self.allow_print {
            flags |= Permissions::PRINTABLE;
        }
        if self.allow_high_quality_print {
            flags |= Permissions::PRINTABLE_IN_HIGH_QUALITY;
        }
        if self.allow_copy {
            flags |= Permissions::COPYABLE;
        }
        if self.allow_modify {
            flags |= Permissions::MODIFIABLE;
        }
        if self.allow_annotate {
            flags |= Permissions::ANNOTABLE;
        }
        if self.allow_fill_forms {
            flags |= Permissions::FILLABLE;
        }
        if self.allow_assemble {
            flags |= Permissions::ASSEMBLABLE;
        }
        flags
    }

    fn from_flags(flags: Permissions) -> PermissionOptions {
        PermissionOptions {
            allow_print: flags.contains(Permissions::PRINTABLE),
            allow_high_quality_print: flags.contains(Permissions::PRINTABLE_IN_HIGH_QUALITY),
            allow_copy: flags.contains(Permissions::COPYABLE),
            allow_modify: flags.contains(Permissions::MODIFIABLE),
            allow_annotate: flags.contains(Permissions::ANNOTABLE),
            allow_fill_forms: flags.contains(Permissions::FILLABLE),
            allow_assemble: flags.contains(Permissions::ASSEMBLABLE),
        }
    }
}

// ---------------------------------------------------------------------------
// Алгоритмы
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum EncryptionAlgorithm {
    /// AES-256, ревизия 6 — актуальный стандарт, PDF 2.0 / Acrobat X и новее.
    #[default]
    Aes256,
    /// AES-128 — совместим с Acrobat 7 и новее.
    Aes128,
    /// RC4 128 бит. Криптографически устарел; оставлен только ради очень
    /// старых программ, которые ничего другого не понимают.
    Rc4Legacy,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProtectOptions {
    /// Пароль на открытие документа. Пусто — документ открывается свободно, но
    /// ограничения из прав доступа продолжают действовать.
    #[serde(default)]
    pub user_password: String,
    /// Пароль владельца — снимает все ограничения. Если не задан,
    /// используется пользовательский.
    #[serde(default)]
    pub owner_password: String,
    #[serde(default)]
    pub algorithm: EncryptionAlgorithm,
    #[serde(default)]
    pub permissions: PermissionOptions,
}

/// Ставит защиту на документ.
pub fn protect(source: &SourceRef, options: &ProtectOptions, output: &Path) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let page_count = pdfdoc::page_count(&doc);

    // Пароль владельца должен быть своим: снять ограничения можно было бы
    // одним лишь пользовательским паролем, а ограничения — это ровно то,
    // что пароль владельца и защищает. Если он не задан, берём случайный и
    // не сообщаем его: он не нужен никому, кроме того, кто его знает.
    let owner = if options.owner_password.is_empty() {
        random_password()
    } else {
        options.owner_password.clone()
    };
    if options.owner_password.is_empty() && options.user_password.is_empty() {
        return Err(AppError::msg(
            "Задайте хотя бы один пароль — на открытие или владельца",
        ));
    }

    let permissions = options.permissions.to_flags();

    // Вся структурная работа — строго до шифрования (см. заметку в шапке файла).
    crate::pdfdoc::prune_unreferenced(&mut doc);
    doc.renumber_objects();
    doc.compress();
    doc.change_producer("marinPDF");
    pdfdoc::strip_protection(&mut doc);
    // Ключ шифрования ревизий 2-4 выводится из идентификатора файла: без него
    // подготовка состояния завершится ошибкой «missing the file /ID elements».
    pdfdoc::ensure_file_id(&mut doc);

    let mut file_key = [0u8; 32];
    fill_random(&mut file_key);

    let state = match options.algorithm {
        EncryptionAlgorithm::Aes256 => {
            let filter: Arc<dyn CryptFilter> = Arc::new(Aes256CryptFilter);
            EncryptionState::try_from(EncryptionVersion::V5 {
                encrypt_metadata: true,
                crypt_filters: BTreeMap::from([(b"StdCF".to_vec(), filter)]),
                file_encryption_key: &file_key,
                stream_filter: b"StdCF".to_vec(),
                string_filter: b"StdCF".to_vec(),
                owner_password: &owner,
                user_password: &options.user_password,
                permissions,
            })
        }
        EncryptionAlgorithm::Aes128 => {
            let filter: Arc<dyn CryptFilter> = Arc::new(Aes128CryptFilter);
            EncryptionState::try_from(EncryptionVersion::V4 {
                document: &doc,
                encrypt_metadata: true,
                crypt_filters: BTreeMap::from([(b"StdCF".to_vec(), filter)]),
                stream_filter: b"StdCF".to_vec(),
                string_filter: b"StdCF".to_vec(),
                owner_password: &owner,
                user_password: &options.user_password,
                permissions,
            })
        }
        EncryptionAlgorithm::Rc4Legacy => {
            let filter: Arc<dyn CryptFilter> = Arc::new(Rc4CryptFilter);
            let _ = filter;
            EncryptionState::try_from(EncryptionVersion::V2 {
                document: &doc,
                owner_password: &owner,
                user_password: &options.user_password,
                key_length: 128,
                permissions,
            })
        }
    }
    .map_err(|e| AppError::msg(format!("Не удалось подготовить шифрование: {e}")))?;

    doc.encrypt(&state)
        .map_err(|e| AppError::msg(format!("Ошибка шифрования: {e}")))?;
    // Зашифрованный файл — тоже пользовательский: пишем через временный, иначе
    // сбой на середине оставил бы обрезанный документ вместо прежнего.
    //
    // Формат записи здесь классический: объектные потоки шифровать нельзя —
    // писатель lopdf не шифрует ни их самих, ни то, что в них лежит. Решение
    // принимает общий писатель, он видит `/Encrypt` в трейлере.
    pdfdoc::write_document(&mut doc, output)?;

    let algorithm = match options.algorithm {
        EncryptionAlgorithm::Aes256 => "AES-256",
        EncryptionAlgorithm::Aes128 => "AES-128",
        EncryptionAlgorithm::Rc4Legacy => "RC4-128",
    };
    let mut outcome = OpOutcome::single(output, page_count, timer.ms())
        .note(format!("Документ зашифрован ({algorithm})"));
    if options.owner_password.is_empty() {
        outcome = outcome.note("Пароль владельца не задан — взят случайный, он не сообщается");
    }
    Ok(outcome)
}

/// Снимает пароль и ограничения. Требует знания действующего пароля —
/// подбором мы не занимаемся.
pub fn unlock(source: &SourceRef, output: &Path) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    let input = source.as_path();

    let mut doc = pdfdoc::load(&input, source.password())?;
    // Признак защиты — `was_encrypted`: у документа, расшифрованного при
    // разборе, `/Encrypt` из трейлера уже убран, и `is_encrypted` отвечает
    // «нет». Отдельная загрузка без пароля ради проверки не только врала,
    // но и для файла с паролем просто падала.
    let was_encrypted = pdfdoc::was_protected(&doc);
    pdfdoc::strip_protection(&mut doc);
    let page_count = pdfdoc::page_count(&doc);
    pdfdoc::save(&mut doc, output)?;

    let note = if was_encrypted {
        "Шифрование и ограничения сняты"
    } else {
        "Файл не был зашифрован — сохранена копия без ограничений"
    };
    let mut outcome = OpOutcome::single(output, page_count, timer.ms()).note(note);
    if was_encrypted {
        outcome = outcome.without_restrictions();
    }
    Ok(outcome)
}

// ---------------------------------------------------------------------------
// Снятие ограничений владельца
// ---------------------------------------------------------------------------

/// Снимает ограничения владельца, не спрашивая пароль владельца.
///
/// Так защищено большинство документов «только для чтения»: пароля на открытие
/// нет — пользовательский пароль пустой, файл открывается двойным щелчком, — но
/// словарь `/Encrypt` несёт флаги `/P`, которыми просмотрщики запрещают печать,
/// копирование и правку. Эти флаги не криптография: содержимое расшифровывается
/// пустым паролем, а запреты держатся на добровольном согласии читающей
/// программы. Пароль владельца проверять незачем — он защищает не данные, а
/// договорённость.
///
/// Подбором мы при этом не занимаемся: документ обязан открываться — пустым
/// паролем или тем, что дал пользователь. Файл, закрытый пользовательским
/// паролем, вернёт `PasswordRequired`, как и любая другая операция.
///
/// Делается всё на `lopdf`, без внешних утилит: объекты расшифровываются ещё
/// при разборе, поэтому остаётся выбросить словарь шифрования вместе со ссылкой
/// на него из трейлера и пересохранить документ.
pub fn remove_restrictions(source: &SourceRef, output: &Path) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    let input = source.as_path();

    // Что именно было запрещено — пригодится для итогового сообщения.
    let before = inspect(&input, source.password()).ok();

    let mut doc = pdfdoc::load(&input, source.password())?;

    // 1. Защита: без этого писатель зашифровал бы файл заново.
    pdfdoc::strip_protection(&mut doc);

    // 2. Ссылка из трейлера. При успешной расшифровке `lopdf` убирает её сам,
    //    но полагаться на это не станем: операция должна оставаться верной и
    //    для файлов, которые разобрались без расшифровки.
    let referenced = doc
        .trailer
        .remove(b"Encrypt")
        .and_then(|object| object.as_reference().ok());

    // 3. Сам словарь шифрования. Без ссылки из трейлера он уже недостижим, и
    //    `pdfdoc::save` вычистил бы его при сборке мусора, но удаляем явно: так
    //    в готовом файле гарантированно не остаётся ни флагов прав, ни хэшей
    //    паролей — даже если порядок шагов при сохранении когда-нибудь изменят.
    let mut removed = 0usize;
    for id in referenced.into_iter().chain(encryption_dictionaries(&doc)) {
        if doc.objects.remove(&id).is_some() {
            removed += 1;
        }
    }

    let page_count = pdfdoc::page_count(&doc);
    pdfdoc::save(&mut doc, output)?;

    let note = match &before {
        Some(info) if info.encrypted => {
            let lifted = info
                .permissions
                .as_ref()
                .map(describe_restrictions)
                .unwrap_or_default();
            if lifted.is_empty() {
                "Ограничения сняты".to_string()
            } else {
                format!("Сняты ограничения: {lifted}")
            }
        }
        _ if removed > 0 => "Ограничения сняты".to_string(),
        _ => "Файл не был защищён — сохранена копия без ограничений".to_string(),
    };

    let mut outcome = OpOutcome::single(output, page_count, timer.ms()).note(note);
    // Ограничения действительно сняты — об этом должен сказать отчёт, а не
    // только примечание в списке.
    if matches!(&before, Some(info) if info.encrypted) || removed > 0 {
        outcome = outcome.without_restrictions();
    }
    Ok(outcome)
}

/// Находит словари стандартного обработчика безопасности среди объектов.
///
/// Опознаём по сочетанию `/Filter /Standard` с полями `/O`, `/U` и `/P`: ничем
/// другим в документе такой набор не встречается, поэтому лишнего не удалим.
fn encryption_dictionaries(doc: &Document) -> Vec<ObjectId> {
    doc.objects
        .iter()
        .filter(|(_, object)| {
            object
                .as_dict()
                .map(|dict| {
                    dict.get(b"Filter")
                        .and_then(|filter| filter.as_name())
                        .map(|name| name == b"Standard")
                        .unwrap_or(false)
                        && dict.has(b"O")
                        && dict.has(b"U")
                        && dict.has(b"P")
                })
                .unwrap_or(false)
        })
        .map(|(id, _)| *id)
        .collect()
}

/// Перечисляет запреты, которые стояли на документе, — человеческим языком.
fn describe_restrictions(permissions: &PermissionOptions) -> String {
    let mut lifted = Vec::new();
    if !permissions.allow_print || !permissions.allow_high_quality_print {
        lifted.push("печать");
    }
    if !permissions.allow_copy {
        lifted.push("копирование текста");
    }
    if !permissions.allow_modify {
        lifted.push("правка");
    }
    if !permissions.allow_annotate {
        lifted.push("примечания");
    }
    if !permissions.allow_fill_forms {
        lifted.push("заполнение форм");
    }
    if !permissions.allow_assemble {
        lifted.push("сборка страниц");
    }
    lifted.join(", ")
}

// ---------------------------------------------------------------------------
// Диагностика защиты
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProtectionInfo {
    pub encrypted: bool,
    /// Нужен ли пароль, чтобы вообще открыть файл.
    pub needs_password: bool,
    /// Открывается ли пустым паролем (защита только «от честных людей»).
    pub opens_with_empty_password: bool,
    pub algorithm: Option<String>,
    pub key_bits: Option<u32>,
    pub permissions: Option<PermissionOptions>,
}

/// Разбирается, как именно защищён файл, — до того, как что-то с ним делать.
pub fn inspect(path: &Path, password: Option<&str>) -> AppResult<ProtectionInfo> {
    // Грузим с паролем: без него сведения о защите файла с паролем на
    // открытие недоступны — такой файл без пароля вообще не читается.
    //
    // Если поданный пароль не подошёл, а файл открывается пустым (защита
    // «только для чтения»), сведения о нём всё равно нужны.
    let has_password = password.map(|p| !p.is_empty()).unwrap_or(false);
    let (doc, opens_empty) = match pdfdoc::load(path, if has_password { password } else { None }) {
        // Подошёл непустой пароль — пустым такой файл не откроется.
        Ok(doc) => (doc, !has_password),
        Err(error) => match pdfdoc::load(path, None) {
            // Открылся пустым паролем: значит, поданный просто не подошёл.
            Ok(doc) => (doc, true),
            Err(_) => return Err(error),
        },
    };

    // Документ с пустым пользовательским паролем `lopdf` расшифровывает прямо
    // при загрузке: `/Encrypt` из трейлера исчезает, и `is_encrypted` отвечает
    // «нет» — хотя на диске файл зашифрован и несёт запреты. Именно так
    // защищено большинство документов «только для чтения», поэтому спрашиваем
    // ещё и `was_encrypted`: он смотрит на состояние, снятое при разборе.
    if !doc.is_encrypted() && !pdfdoc::was_protected(&doc) {
        return Ok(ProtectionInfo {
            encrypted: false,
            needs_password: false,
            opens_with_empty_password: true,
            algorithm: None,
            key_bits: None,
            permissions: None,
        });
    }

    // Состояние либо получено при разборе, либо выводится из пароля: у уже
    // расшифрованного документа `decode` брать нечего — `/Encrypt` удалён.
    let state = doc.encryption_state.clone().or_else(|| {
        let candidate = password.unwrap_or("");
        EncryptionState::decode(&doc, candidate.as_bytes()).ok()
    });

    let (algorithm, key_bits, permissions) = match &state {
        Some(s) => {
            let label = match (s.version(), s.revision()) {
                (5, _) | (_, 6) => "AES-256",
                (4, _) => "AES-128 / RC4-128",
                (2, _) => "RC4",
                _ => "стандартный обработчик",
            };
            (
                Some(label.to_string()),
                s.key_length().map(|l| (l * 8) as u32),
                Some(PermissionOptions::from_flags(s.permissions())),
            )
        }
        None => (None, None, None),
    };

    Ok(ProtectionInfo {
        encrypted: true,
        needs_password: !opens_empty,
        opens_with_empty_password: opens_empty,
        algorithm,
        key_bits,
        permissions,
    })
}

// ---------------------------------------------------------------------------
// Случайность
// ---------------------------------------------------------------------------

/// Заполняет буфер криптографически стойкими случайными байтами.
fn fill_random(buffer: &mut [u8]) {
    use rand::RngExt as _;
    let mut rng = rand::rng();
    rng.fill(buffer);
}

/// Случайный пароль владельца: буквы и цифры, без знаков препинания.
///
/// Спецификация PDF (ISO 32000-1, 7.6.3.4) держит пароль владельца в
/// 32 байтах и требует простой ASCII: непечатные символы туда попадать не
/// должны.
fn random_password() -> String {
    const ALPHABET: &[u8] = b"abcdefghijkmnopqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut bytes = [0u8; 24];
    fill_random(&mut bytes);
    bytes
        .iter()
        .map(|byte| ALPHABET[usize::from(*byte) % ALPHABET.len()] as char)
        .collect()
}
