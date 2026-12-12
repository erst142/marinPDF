//! Парольная защита не должна теряться при записи.
//!
//! Файл с паролем при разборе расшифровывается, и защита с него снимается:
//! `/Encrypt` уходит из трейлера, а параметры шифрования остаются в состоянии
//! документа. Если такой файл сохранить как есть, он выйдет **без пароля** —
//! а человек будет считать, что документ защищён. Здесь проверяется весь путь:
//! постановка пароля, правка защищённого документа и запись результата.

use std::path::PathBuf;

use lopdf::{dictionary, Document, Object, ObjectId, Stream};
use marinpdf_lib::ops::secure::{EncryptionAlgorithm, PermissionOptions, ProtectOptions};
use marinpdf_lib::ops::SourceRef;
use marinpdf_lib::{pdfdoc, util};

const ПАРОЛЬ: &str = "секретный-пароль";
const ВЛАДЕЛЕЦ: &str = "пароль-владельца";

/// Папка с файлами теста: убирается вместе с собой.
struct Sandbox {
    dir: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Sandbox {
        let dir = std::env::temp_dir()
            .join("marinpdf-tests")
            .join(format!("{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).expect("создать временную папку");
        Sandbox { dir }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Документ из одной страницы с текстом.
///
/// Содержимое потока не сжимается: так видно, что в зашифрованном файле его
/// действительно нет открытым текстом, а не спрятало сжатие.
fn документ_с_текстом() -> Document {
    let mut doc = Document::with_version("1.7");

    let шрифт = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let содержимое = doc.add_object(Stream::new(
        dictionary! {},
        b"BT /F1 12 Tf 20 100 Td (Hello) Tj ET".to_vec(),
    ));
    let лист = doc.add_object(dictionary! {
        "Type" => "Page",
        "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
        "Resources" => dictionary! {
            "Font" => dictionary! { "F1" => Object::Reference(шрифт) },
        },
        "Contents" => Object::Reference(содержимое),
    });
    let узел = doc.add_object(dictionary! {
        "Type" => "Pages",
        "Count" => 1,
        "Kids" => Object::Array(vec![Object::Reference(лист)]),
    });
    doc.get_dictionary_mut(лист)
        .expect("словарь страницы")
        .set("Parent", Object::Reference(узел));
    let каталог = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => Object::Reference(узел),
    });
    doc.trailer.set("Root", Object::Reference(каталог));
    doc
}

/// Содержимое потока страницы — как есть.
fn содержимое_страницы(doc: &Document, page_id: ObjectId) -> String {
    let Some(поток) = doc
        .get_dictionary(page_id)
        .ok()
        .and_then(|d| d.get(b"Contents").ok())
        .and_then(|o| o.as_reference().ok())
        .and_then(|id| doc.get_object(id).ok())
        .and_then(|o| o.as_stream().ok().cloned())
    else {
        return String::new();
    };
    String::from_utf8_lossy(&поток.content).to_string()
}

/// Флаги доступа (`/P`) файла — младшие 32 бита.
///
/// `/P` — 32-битное число со знаком, но обработчик безопасности выставляет в
/// нём и зарезервированные биты, поэтому сравниваются только младшие 32 бита.
fn флаги_доступа(path: &std::path::Path, password: &str) -> u32 {
    let doc = pdfdoc::load(path, Some(password)).expect("открыть файл с паролем");
    let state = doc.encryption_state.clone().expect("состояние шифрования");
    (state.permissions().bits() & 0xFFFF_FFFF) as u32
}

/// Ставит пароль, правит документ и пишет результат — так, как это делает
/// человек с защищённым файлом.
///
/// `сохранить` — какой путь записи проверяем: общий писатель или обычное
/// сохранение с пересжатием потоков.
fn защита_переживает_правку(algorithm: EncryptionAlgorithm, сохранить: bool) {
    let sandbox = Sandbox::new(&format!("encryption-{algorithm:?}-{сохранить}"));
    let исходный = sandbox.path("исходный.pdf");
    let защищённый = sandbox.path("защищённый.pdf");
    let после_правки = sandbox.path("после-правки.pdf");

    let mut doc = документ_с_текстом();
    pdfdoc::write_document(&mut doc, &исходный).expect("записать исходный документ");

    // Пароль на открытие.
    let source = SourceRef {
        path: util::path_str(&исходный),
        pages: None,
        password: None,
    };
    let options = ProtectOptions {
        user_password: ПАРОЛЬ.to_string(),
        // Пароль владельца — свой: если он совпадает с пользовательским, то
        // проверка «открывается паролем владельца» ничего не значит.
        owner_password: ВЛАДЕЛЕЦ.to_string(),
        algorithm,
        permissions: PermissionOptions {
            allow_print: false,
            ..PermissionOptions::default()
        },
    };
    marinpdf_lib::ops::secure::protect(&source, &options, &защищённый)
        .expect("поставить пароль на документ");

    assert!(
        pdfdoc::load(&защищённый, None).is_err(),
        "защищённый файл не должен открываться без пароля"
    );

    // Открываем паролем и вносим правку: поворачиваем страницу.
    let mut doc = pdfdoc::load(&защищённый, Some(ПАРОЛЬ)).expect("открыть с паролем");
    let страница = pdfdoc::page_ids(&doc)[0];
    doc.get_dictionary_mut(страница)
        .expect("словарь страницы")
        .set("Rotate", 90i64);

    if сохранить {
        pdfdoc::save(&mut doc, &после_правки).expect("сохранить документ с защитой");
    } else {
        pdfdoc::write_document(&mut doc, &после_правки).expect("записать документ с защитой");
    }

    assert!(
        pdfdoc::load(&после_правки, None).is_err(),
        "защита потерялась: файл открылся без пароля"
    );

    let заново = pdfdoc::load(&после_правки, Some(ПАРОЛЬ)).expect("открыть результат с паролем");
    assert_eq!(pdfdoc::page_count(&заново), 1, "страница должна остаться на месте");
    let страница = pdfdoc::page_ids(&заново)[0];
    assert_eq!(
        pdfdoc::page_rotation(&заново, страница),
        90i64,
        "правка должна была сохраниться"
    );
    assert!(
        содержимое_страницы(&заново, страница).contains("Hello"),
        "текст должен остаться на месте"
    );

    // Паролем владельца — тоже: он в состоянии шифрования не менялся.
    let владельцем =
        pdfdoc::load(&после_правки, Some(ВЛАДЕЛЕЦ)).expect("открыть паролем владельца");
    assert_eq!(
        pdfdoc::page_count(&владельцем),
        1,
        "страница должна остаться на месте"
    );

    // Запреты доступа на месте: печать по-прежнему запрещена. Флаги `/P`
    // сравниваются по смыслу, а не побитово: обработчик безопасности
    // выставляет зарезервированные биты, и они в сравнении не участвуют.
    let сведения =
        marinpdf_lib::ops::secure::inspect(&после_правки, Some(ПАРОЛЬ)).expect("проверить защиту файла");
    let права = сведения.permissions.expect("сведения о правах доступа");
    assert!(!права.allow_print, "запрет на печать должен был сохраниться");

    // Флаги `/P` пережили операцию без изменений.
    assert_eq!(
        флаги_доступа(&защищённый, ПАРОЛЬ),
        флаги_доступа(&после_правки, ПАРОЛЬ),
        "флаги доступа должны были сохраниться"
    );

    // Содержимое в файле — зашифровано, а не спрятано сжатием.
    let байты = std::fs::read(&после_правки).expect("прочитать записанный файл");
    assert!(
        !байты.windows(5).any(|окно| окно == b"Hello"),
        "в записанном файле текст остался открытым"
    );
}

/// Защищённый документ после правки должен остаться защищённым.
#[test]
fn encryption_survives_an_edit_and_a_save() {
    защита_переживает_правку(EncryptionAlgorithm::Aes256, false);
}

/// Кэш вкладки после записи защищённого документа должен хранить содержимое,
/// а не шифротекст.
///
/// Писатель шифрует документ на месте, и в кэш такой класть нельзя: читатель
/// взял бы из кэша шифротекст вместо содержимого и увидел бы мусор вместо
/// текста.
#[test]
fn a_cached_protected_document_stays_readable() {
    let sandbox = Sandbox::new("encryption-cache");
    let исходный = sandbox.path("исходный.pdf");
    let защищённый = sandbox.path("защищённый.pdf");
    let после_правки = sandbox.path("после-правки.pdf");

    let mut doc = документ_с_текстом();
    pdfdoc::write_document(&mut doc, &исходный).expect("записать исходный документ");

    let source = SourceRef {
        path: util::path_str(&исходный),
        pages: None,
        password: None,
    };
    let options = ProtectOptions {
        user_password: ПАРОЛЬ.to_string(),
        owner_password: ВЛАДЕЛЕЦ.to_string(),
        algorithm: EncryptionAlgorithm::Aes256,
        permissions: PermissionOptions {
            allow_print: false,
            ..PermissionOptions::default()
        },
    };
    marinpdf_lib::ops::secure::protect(&source, &options, &защищённый)
        .expect("поставить пароль на документ");

    // Открываем паролем и сохраняем через общий писатель: он оставляет
    // документ в кэше вкладки.
    let doc = pdfdoc::load(&защищённый, Some(ПАРОЛЬ)).expect("открыть с паролем");
    pdfdoc::save_cached(doc, &после_правки, Some(ПАРОЛЬ)).expect("сохранить с кэшем");

    // Кэш отдаёт разобранный документ: текст в нём открытый. Проверка идёт
    // сразу после записи: запись в кэше самая свежая, и её не вытеснили
    // другие файлы, открытые параллельно.
    let из_кэша = pdfdoc::load(&после_правки, Some(ПАРОЛЬ)).expect("открыть результат с паролем");
    let страница = pdfdoc::page_ids(&из_кэша)[0];
    assert!(
        содержимое_страницы(&из_кэша, страница).contains("Hello"),
        "в кэше лежит шифротекст, а не содержимое"
    );

    // Файл на диске защищён.
    assert!(
        pdfdoc::load(&после_правки, None).is_err(),
        "защита потерялась: файл открылся без пароля"
    );
}

/// То же через обычный путь сохранения: он тоже должен вернуть защиту.
#[test]
fn encryption_survives_the_common_save_path() {
    защита_переживает_правку(EncryptionAlgorithm::Aes256, true);
}

/// Ревизии 2–4 выводят ключ из идентификатора файла, поэтому там особенно
/// важно, что `/ID` дожил до записи: иначе пароль перестанет подходить.
#[test]
fn encryption_survives_with_an_older_algorithm() {
    защита_переживает_правку(EncryptionAlgorithm::Aes128, false);
    защита_переживает_правку(EncryptionAlgorithm::Rc4Legacy, false);
}

/// Пароль владельца и запреты доступа должны пережить операцию.
///
/// Владелец снимает ограничения своим паролем — значит, он должен и дальше
/// подходить к файлу, а запреты (флаги `/P`) — оставаться на месте.
#[test]
fn the_owner_password_and_the_restrictions_survive() {
    let sandbox = Sandbox::new("encryption-owner");
    let исходный = sandbox.path("исходный.pdf");
    let защищённый = sandbox.path("защищённый.pdf");
    let после_правки = sandbox.path("после-правки.pdf");

    let mut doc = документ_с_текстом();
    pdfdoc::write_document(&mut doc, &исходный).expect("записать исходный документ");

    let source = SourceRef {
        path: util::path_str(&исходный),
        pages: None,
        password: None,
    };
    let options = ProtectOptions {
        user_password: ПАРОЛЬ.to_string(),
        owner_password: ВЛАДЕЛЕЦ.to_string(),
        algorithm: EncryptionAlgorithm::Aes256,
        permissions: PermissionOptions {
            allow_print: false,
            ..PermissionOptions::default()
        },
    };
    marinpdf_lib::ops::secure::protect(&source, &options, &защищённый)
        .expect("поставить пароль на документ");

    // Открываем паролем пользователя и вносим правку.
    let mut doc = pdfdoc::load(&защищённый, Some(ПАРОЛЬ)).expect("открыть с паролем");
    let страница = pdfdoc::page_ids(&doc)[0];
    doc.get_dictionary_mut(страница)
        .expect("словарь страницы")
        .set("Rotate", 90i64);
    pdfdoc::write_document(&mut doc, &после_правки).expect("записать документ с защитой");

    assert!(
        pdfdoc::load(&после_правки, None).is_err(),
        "защита потерялась: файл открылся без пароля"
    );

    // С исходным паролем — открывается, правка на месте.
    let заново = pdfdoc::load(&после_правки, Some(ПАРОЛЬ)).expect("открыть с паролем");
    assert_eq!(
        pdfdoc::page_rotation(&заново, pdfdoc::page_ids(&заново)[0]),
        90i64,
        "правка должна была сохраниться"
    );

    // С паролем владельца — тоже: он в состоянии шифрования не менялся.
    let владельцем = pdfdoc::load(&после_правки, Some(ВЛАДЕЛЕЦ)).expect("открыть паролем владельца");
    assert_eq!(pdfdoc::page_count(&владельцем), 1, "страница должна остаться на месте");

    // Запреты доступа на месте: печать по-прежнему запрещена.
    let сведения = marinpdf_lib::ops::secure::inspect(&после_правки, Some(ПАРОЛЬ))
        .expect("проверить защиту файла");
    let права = сведения.permissions.expect("сведения о правах доступа");
    assert!(!права.allow_print, "запрет на печать должен был сохраниться");

    // Флаги `/P` пережили операцию без изменений.
    assert_eq!(
        флаги_доступа(&защищённый, ПАРОЛЬ),
        флаги_доступа(&после_правки, ПАРОЛЬ),
        "флаги доступа должны были сохраниться"
    );
}
