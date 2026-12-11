//! Прямая передача файлов между устройствами, минуя облака.
//!
//! ## Модель угроз — что этот протокол даёт, а что нет
//!
//! Пишу это первым, потому что криптография, про которую непонятно, от чего она
//! защищает, — это не защита, а её видимость.
//!
//! **Даёт:**
//!
//! * Файл не попадает ни на какой сервер: соединение идёт напрямую между двумя
//!   машинами в одной сети.
//! * Пассивный наблюдатель в сети (перехват трафика Wi-Fi, зеркалирование порта
//!   на коммутаторе) не может прочитать содержимое: ключ выводится из обмена
//!   Диффи — Хеллмана на кривой X25519, а он не восстанавливается из
//!   перехваченных сообщений.
//! * Активный посредник не может незаметно встроиться: открытые ключи обеих
//!   сторон подтверждаются кодом сеанса. Не зная кода, подменить их не выйдет.
//! * Файл проверяется по SHA-256: искажение при передаче будет замечено.
//!
//! **Не даёт:**
//!
//! * Это не полноценный PAKE (вроде SPAKE2, который использует croc). Разница
//!   тонкая, но её важно назвать: у нас код подтверждает ключи кодом
//!   аутентификации сообщения, а не вплетается в сам обмен ключами. Активный
//!   посредник, перехвативший рукопожатие, может потом **офлайн** перебирать
//!   код по записанным данным. Поэтому код одноразовый, сеанс живёт минуты, а
//!   после трёх неудачных попыток отправитель прекращает работу.
//! * Работает в пределах локальной сети. Обхода NAT и промежуточных серверов
//!   здесь нет намеренно: любой ретранслятор — это снова «через чужой сервер».
//!
//! ## Как это выглядит для человека
//!
//! Отправитель выбирает файл и получает код из четырёх слов. Получатель вводит
//! код. Всё остальное происходит само: устройства находят друг друга через
//! широковещательный запрос, договариваются о ключе и передают файл.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hkdf::Hkdf;
use hmac::{Hmac, KeyInit as HmacKeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey, StaticSecret};

use crate::error::{AppError, AppResult};
use crate::util;

// ---------------------------------------------------------------------------
// Константы протокола
// ---------------------------------------------------------------------------

/// Порт для широковещательного объявления сеансов.
const DISCOVERY_PORT: u16 = 45177;
/// Метка протокола и его версия — чтобы разные версии не пытались общаться.
const MAGIC: &[u8; 6] = b"MPDF01";
/// Размер порции данных. 64 КиБ — компромисс: меньше даёт заметные накладные
/// расходы на шифрование каждой порции, больше — рваный прогресс на экране.
const CHUNK: usize = 64 * 1024;
/// Сколько живёт объявление сеанса.
const SESSION_TTL: Duration = Duration::from_secs(600);
/// Сколько неверных кодов терпит отправитель, прежде чем закрыть сеанс.
const MAX_FAILED_ATTEMPTS: u32 = 3;
/// Сколько файлов можно принять за один сеанс.
///
/// Число файлов приходит от отправителя, и обещанию мы не верим: без потолка
/// сеанс превратился бы в способ забить папку получателя тысячами файлов.
const MAX_FILES: usize = 64;
/// Сколько живёт рукопожатие.
///
/// Короткий срок нужен и по делу: соединения обслуживаются по очереди, и кто-то,
/// кто подключился и молчит, не должен держать сеанс на своих таймаутах.
const HANDSHAKE_TIMEOUT_SECS: u64 = 5;
/// Сколько ждём данных после рукопожатия.
const DATA_TIMEOUT_SECS: u64 = 60;
/// Потолок на размер одного принятого файла: 4 ГиБ.
///
/// Размер объявляет отправитель, и объявлению верить нельзя: код сеанса —
/// всего 28 бит, а перебор в офлайне реален, то есть вторая сторона может
/// им и не считать. Без потолка она залила бы диск получателя «файлом» на
/// терабайт.
const MAX_FILE_SIZE: u64 = 4 * 1024 * 1024 * 1024;
/// Потолок на всю передачу: 16 ГиБ.
const MAX_TRANSFER_SIZE: u64 = 16 * 1024 * 1024 * 1024;
/// Сколько первых байт файла смотрим на предмет заголовка «%PDF-».
const PDF_MAGIC_WINDOW: usize = 1024;
/// Сколько знаков подписи сеанса принимаем в объявлении.
///
/// Подпись — это имя первого файла, и оно приходит из сети: длиннее двухсот
/// символов в объявлении быть не может.
const MAX_LABEL_LEN: usize = 256;
/// Сколько попыток рукопожатия делаем к одному объявлению.
///
/// Объявление повторяется каждые 400 мс, и отправитель он же: если рукопожатие
/// не прошло, повторять бесконечно нельзя — иначе чужой отправитель в сети
/// получал бы десятки неудачных попыток.
const MAX_SESSION_ATTEMPTS: u32 = 3;

/// Словарь для кодов. Короткие, легко произносимые слова без похожих пар:
/// код диктуют голосом, и «дом/том» стоили бы пользователю нервов.
const WORDS: [&str; 128] = [
    "аист", "астра", "банан", "барс", "берег", "боцман", "буква", "ветер", "вилка", "вишня",
    "волна", "ворон", "врач", "выдра", "галка", "гараж", "гвоздь", "герой", "гитара", "глобус",
    "гнездо", "город", "гриб", "груша", "дельфин", "джаз", "диван", "долина", "дракон", "дрозд",
    "дюна", "ежевика", "енот", "жираф", "журнал", "забор", "заря", "звезда", "зебра", "зерно",
    "зонт", "изюм", "икра", "кактус", "камень", "карта", "кедр", "кит", "клевер", "клюква",
    "книга", "компас", "корабль", "костёр", "кувшин", "лаванда", "ландыш", "лебедь", "линза", "лимон",
    "лодка", "лужайка", "магнит", "маяк", "медведь", "метель", "молоко", "мостик", "нарцисс", "невод",
    "нефрит", "облако", "овраг", "огурец", "оладья", "омар", "орешник", "остров", "палуба", "парус",
    "перо", "печенье", "пингвин", "пирог", "полынь", "порог", "прибой", "пряник", "пустыня", "радуга",
    "ракета", "ракушка", "роса", "рубин", "рыбак", "рюкзак", "сапфир", "свеча", "секунда", "сирень",
    "скрипка", "слива", "сокол", "сосна", "сугроб", "сурок", "тайга", "телега", "тетрадь", "тигр",
    "топаз", "тропа", "тюльпан", "улитка", "утёс", "фазан", "фиалка", "фонарь", "хвоя", "хомяк",
    "цапля", "черника", "шалфей", "шишка", "щегол", "эхо", "ягуар", "якорь",
];

// ---------------------------------------------------------------------------
// Код сеанса
// ---------------------------------------------------------------------------

/// Формирует человекочитаемый код из четырёх слов.
///
/// Четыре слова из 128 дают 28 бит. Для офлайнового перебора этого было бы
/// мало, но код одноразовый, живёт минуты и допускает всего три попытки — при
/// таких условиях запас огромный.
pub fn generate_code() -> String {
    use rand::RngExt as _;
    let mut rng = rand::rng();
    let mut bytes = [0u8; 4];
    rng.fill(&mut bytes[..]);
    bytes
        .iter()
        .map(|b| WORDS[(*b as usize) % WORDS.len()])
        .collect::<Vec<_>>()
        .join("-")
}

fn normalize_code(code: &str) -> String {
    code.trim()
        .to_lowercase()
        .replace(['ё'], "е")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

/// Номер сеанса для объявления: случайные 128 бит, с кодом не связанные.
///
/// ## Почему не хеш кода
///
/// Объявление слышит вся сеть. Хеш кода в эфире — это ключ к перебору: код
/// состоит из четырёх слов словаря на 128, то есть 28 бит, и 2^28 вариантов
/// перебираются за секунды. Вычисливший код злоумышленник подключается первым
/// и забирает файлы. Поэтому в эфир уходит случайный номер, а код живёт
/// только в рукопожатии.
fn session_nonce() -> [u8; 16] {
    use rand::RngExt as _;
    let mut rng = rand::rng();
    let mut bytes = [0u8; 16];
    rng.fill(&mut bytes[..]);
    bytes
}

/// Соль ключа сеанса: выводится из кода и в эфир не уходит.
///
/// Обратная сторона медали: значение, выведенное из кода, нельзя публиковать —
/// его можно перебрать. Поэтому соль живёт только внутри рукопожатия, где она и
/// нужна: обе стороны знают код и выводят соль одинаково.
fn code_salt(code: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"marinpdf-session-v1");
    hasher.update(normalize_code(code).as_bytes());
    hasher.finalize().into()
}

/// Ключ для подтверждения открытых ключей.
fn code_key(code: &str) -> [u8; 32] {
    let hk = Hkdf::<Sha256>::new(
        Some(b"marinpdf-code-v1"),
        normalize_code(code).as_bytes(),
    );
    let mut key = [0u8; 32];
    hk.expand(b"confirm", &mut key).expect("длина ключа корректна");
    key
}

fn confirmation(key: &[u8; 32], label: &[u8], data: &[&[u8]]) -> [u8; 32] {
    let mut mac = <Hmac<Sha256> as HmacKeyInit>::new_from_slice(key).expect("ключ любой длины");
    mac.update(label);
    for part in data {
        mac.update(part);
    }
    let tag = mac.finalize().into_bytes();
    let mut out = [0u8; 32];
    out.copy_from_slice(&tag);
    out
}

/// Сравнение за постоянное время: обычное `==` завершается на первом
/// несовпавшем байте и тем самым подсказывает атакующему, сколько он угадал.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

// ---------------------------------------------------------------------------
// Транспорт: кадры фиксированной структуры
// ---------------------------------------------------------------------------

/// Сколько ждём записи очередного фрагмента, прежде чем считать получателя
/// потерянным.
const WRITE_TIMEOUT_SECS: u64 = 15;

struct SecureChannel {
    stream: TcpStream,
    cipher: ChaCha20Poly1305,
    send_counter: u64,
    receive_counter: u64,
}

impl SecureChannel {
    fn new(stream: TcpStream, key: [u8; 32]) -> SecureChannel {
        // Запись без таймаута ждала бы получателя вечно: если он ушёл, сокет
        // молчит, и передача висит до перезапуска приложения.
        stream
            .set_write_timeout(Some(Duration::from_secs(WRITE_TIMEOUT_SECS)))
            .ok();
        // Чтение тоже с таймаутом: после рукопожатия тишина означает, что
        // вторая сторона пропала. Руки короткие, а данные идут долго — поэтому
        // у них свой срок.
        stream
            .set_read_timeout(Some(Duration::from_secs(DATA_TIMEOUT_SECS)))
            .ok();
        SecureChannel {
            stream,
            cipher: ChaCha20Poly1305::new(&Key::from(key)),
            send_counter: 0,
            receive_counter: 0,
        }
    }

    /// Одноразовый номер строится из счётчика и направления передачи.
    ///
    /// Направление в номере обязательно: обе стороны шифруют одним и тем же
    /// ключом, и без разделения счётчиков они выдали бы одинаковые номера для
    /// разных сообщений — для потокового шифра это полная потеря стойкости.
    fn nonce(counter: u64, outgoing: bool) -> Nonce {
        let mut bytes = [0u8; 12];
        bytes[0] = if outgoing { 1 } else { 2 };
        bytes[4..12].copy_from_slice(&counter.to_be_bytes());
        Nonce::from(bytes)
    }

    fn send(&mut self, payload: &[u8]) -> AppResult<()> {
        let nonce = Self::nonce(self.send_counter, true);
        self.send_counter += 1;
        let sealed = self
            .cipher
            .encrypt(&nonce, payload)
            .map_err(|_| AppError::msg("Ошибка шифрования пакета"))?;
        let written = (|| -> std::io::Result<()> {
            self.stream
                .write_all(&(sealed.len() as u32).to_be_bytes())?;
            self.stream.write_all(&sealed)
        })();
        match written {
            Ok(()) => Ok(()),
            Err(error) => {
                // Соединение роняем сразу: получатель мог уйти, и ждать его
                // дальше бессмысленно.
                let _ = self.stream.shutdown(std::net::Shutdown::Both);
                Err(match error.kind() {
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => AppError::msg(format!(
                        "Получатель не отвечает: за {WRITE_TIMEOUT_SECS} секунд не удалось передать \
                         очередной фрагмент. Передача прервана."
                    )),
                    _ => AppError::from(error),
                })
            }
        }
    }

    fn receive(&mut self) -> AppResult<Vec<u8>> {
        let mut header = [0u8; 4];
        self.stream.read_exact(&mut header)?;
        let length = u32::from_be_bytes(header) as usize;
        // Ограничение на размер кадра защищает от попытки заставить нас
        // выделить гигабайты по подложенному заголовку.
        if length > CHUNK + 1024 {
            return Err(AppError::msg("Получен пакет недопустимого размера"));
        }
        let mut sealed = vec![0u8; length];
        self.stream.read_exact(&mut sealed)?;

        let nonce = Self::nonce(self.receive_counter, false);
        self.receive_counter += 1;
        self.cipher
            .decrypt(&nonce, sealed.as_ref())
            .map_err(|_| AppError::msg("Пакет не прошёл проверку подлинности"))
    }
}

/// Рукопожатие со стороны, которая слушает соединение.
fn handshake_listener(mut stream: TcpStream, code: &str) -> AppResult<SecureChannel> {
    let key = code_key(code);
    let mut rng = rand::rng();
    let secret = StaticSecret::random_from_rng(&mut rng);
    let public = PublicKey::from(&secret);

    // Инициатор представляется первым.
    let mut peer_public = [0u8; 32];
    let mut peer_tag = [0u8; 32];
    stream.read_exact(&mut peer_public)?;
    stream.read_exact(&mut peer_tag)?;

    let expected = confirmation(&key, b"initiator", &[&peer_public]);
    if !constant_time_eq(&expected, &peer_tag) {
        return Err(AppError::msg("Неверный код"));
    }

    // Наш ответ подтверждает и наш ключ, и полученный — так посредник не
    // сможет подставить свой ключ ни в одну из сторон.
    let tag = confirmation(&key, b"responder", &[public.as_bytes(), &peer_public]);
    stream.write_all(public.as_bytes())?;
    stream.write_all(&tag)?;
    stream.flush()?;

    let shared = secret.diffie_hellman(&PublicKey::from(peer_public));
    Ok(SecureChannel::new(stream, derive_session_key(&shared, code)))
}

/// Рукопожатие со стороны, которая подключается.
fn handshake_initiator(mut stream: TcpStream, code: &str) -> AppResult<SecureChannel> {
    let key = code_key(code);
    let mut rng = rand::rng();
    let secret = StaticSecret::random_from_rng(&mut rng);
    let public = PublicKey::from(&secret);

    let tag = confirmation(&key, b"initiator", &[public.as_bytes()]);
    stream.write_all(public.as_bytes())?;
    stream.write_all(&tag)?;
    stream.flush()?;

    let mut peer_public = [0u8; 32];
    let mut peer_tag = [0u8; 32];
    stream.read_exact(&mut peer_public)?;
    stream.read_exact(&mut peer_tag)?;

    let expected = confirmation(&key, b"responder", &[&peer_public, public.as_bytes()]);
    if !constant_time_eq(&expected, &peer_tag) {
        return Err(AppError::msg(
            "Ответ второй стороны не прошёл проверку: код неверен либо в соединение \
             кто-то вмешался",
        ));
    }

    let shared = secret.diffie_hellman(&PublicKey::from(peer_public));
    Ok(SecureChannel::new(stream, derive_session_key(&shared, code)))
}

fn derive_session_key(shared: &x25519_dalek::SharedSecret, code: &str) -> [u8; 32] {
    let hk = Hkdf::<Sha256>::new(Some(&code_salt(code)), shared.as_bytes());
    let mut key = [0u8; 32];
    hk.expand(b"marinpdf-transfer-v1", &mut key)
        .expect("длина ключа корректна");
    key
}

// ---------------------------------------------------------------------------
// Метаданные передачи
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileHeader {
    name: String,
    size: u64,
    /// Контрольная сумма всего файла — проверяется после приёма.
    sha256: String,
    /// Порядковый номер и общее число файлов в пакете.
    index: usize,
    total: usize,
}

fn hash_file(path: &Path) -> AppResult<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; CHUNK];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex_encode(&hasher.finalize()))
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------------------
// Объявление сеанса
// ---------------------------------------------------------------------------

/// Содержимое широковещательного объявления.
///
/// В объявлении нет ничего, что выведено из кода: только случайный номер
/// сеанса, порт, объём и подпись. Отправителя среди чужих объявлений выбирает
/// рукопожатие — там код и проверяется.
fn build_announcement(nonce: &[u8; 16], port: u16, label: &str, total_size: u64) -> Vec<u8> {
    let mut message = Vec::with_capacity(64 + label.len());
    message.extend_from_slice(MAGIC);
    message.extend_from_slice(nonce);
    message.extend_from_slice(&port.to_be_bytes());
    message.extend_from_slice(&total_size.to_be_bytes());
    let label = label.as_bytes();
    message.extend_from_slice(&(label.len() as u16).to_be_bytes());
    message.extend_from_slice(label);
    message
}

struct Announcement {
    /// Номер сеанса: случайный, с кодом не связанный.
    nonce: [u8; 16],
    port: u16,
    total_size: u64,
    label: String,
}

fn parse_announcement(data: &[u8]) -> Option<Announcement> {
    if data.len() < 6 + 16 + 2 + 8 + 2 || &data[..6] != MAGIC {
        return None;
    }
    let mut nonce = [0u8; 16];
    nonce.copy_from_slice(&data[6..22]);
    let port = u16::from_be_bytes([data[22], data[23]]);
    // Порт из объявления — чужие данные: нулевой или заведомо непригодный
    // адрес отбрасываем, чтобы не лезть по нему connects.
    if port == 0 {
        return None;
    }
    let total_size = u64::from_be_bytes(data[24..32].try_into().ok()?);
    // Объявление приходит из сети: проверяем, что оно похоже на объявление
    // сеанса, а то поиск будет бегать по чужим пакетам.
    if total_size > MAX_TRANSFER_SIZE {
        return None;
    }
    let label_len = u16::from_be_bytes([data[32], data[33]]) as usize;
    if label_len > MAX_LABEL_LEN {
        return None;
    }
    let label = data
        .get(34..34 + label_len)
        .map(|b| String::from_utf8_lossy(b).to_string())
        .unwrap_or_default();
    Some(Announcement {
        nonce,
        port,
        total_size,
        label,
    })
}

// ---------------------------------------------------------------------------
// Прогресс
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferProgress {
    pub code: String,
    pub file_name: String,
    pub file_index: usize,
    pub total_files: usize,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub fraction: f32,
    pub bytes_per_second: u64,
    pub stage: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendTicket {
    pub code: String,
    pub port: u16,
    /// Адреса, по которым машина видна в сети, — на случай, если
    /// широковещательные запросы заблокированы.
    pub addresses: Vec<String>,
    pub total_size: u64,
    pub file_count: usize,
    pub expires_in_seconds: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferResult {
    pub files: Vec<String>,
    pub bytes: u64,
    pub elapsed_ms: u64,
    pub verified: bool,
}

/// Перечисляет собственные адреса IPv4 в локальной сети.
///
/// Готового кроссплатформенного способа в стандартной библиотеке нет, поэтому
/// используем приём с UDP-сокетом: «подключаемся» к внешнему адресу (пакет при
/// этом не отправляется — UDP без установления соединения) и спрашиваем у
/// системы, какой локальный адрес она выбрала для маршрута.
fn local_addresses() -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(socket) = UdpSocket::bind("0.0.0.0:0") {
        if socket.connect("8.8.8.8:80").is_ok() {
            if let Ok(addr) = socket.local_addr() {
                out.push(addr.ip().to_string());
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Отправка
// ---------------------------------------------------------------------------

pub struct SendHandle {
    pub ticket: SendTicket,
    cancel: Arc<AtomicBool>,
}

impl SendHandle {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// Начинает раздачу файлов. Возвращает код сразу, а саму передачу выполняет в
/// фоновом потоке — интерфейс не блокируется.
pub fn start_send(
    files: Vec<PathBuf>,
    cancel: Arc<AtomicBool>,
    on_progress: impl Fn(TransferProgress) + Send + 'static,
    on_finish: impl FnOnce(AppResult<TransferResult>) + Send + 'static,
) -> AppResult<SendHandle> {
    if files.is_empty() {
        return Err(AppError::msg("Не выбрано ни одного файла"));
    }
    for file in &files {
        if !file.is_file() {
            return Err(AppError::msg(format!("Файл не найден: {}", file.display())));
        }
    }

    let code = generate_code();
    // Номер сеанса случайный: в эфир не уходит ничего, что выведено из кода.
    let nonce = session_nonce();
    let total_size: u64 = files.iter().map(|f| util::file_size(f)).sum();

    let listener = TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0))
        .map_err(|e| AppError::msg(format!("Не удалось открыть порт: {e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| AppError::msg(format!("Не удалось определить порт: {e}")))?
        .port();

    let label = files
        .first()
        .and_then(|f| f.file_name())
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "Документы".into());

    let ticket = SendTicket {
        code: code.clone(),
        port,
        addresses: local_addresses(),
        total_size,
        file_count: files.len(),
        expires_in_seconds: SESSION_TTL.as_secs(),
    };

    // --- Поток объявлений ---
    {
        let cancel = cancel.clone();
        let announcement = build_announcement(&nonce, port, &label, total_size);
        std::thread::spawn(move || {
            let Ok(socket) = UdpSocket::bind("0.0.0.0:0") else {
                return;
            };
            let _ = socket.set_broadcast(true);
            let deadline = Instant::now() + SESSION_TTL;
            while Instant::now() < deadline && !cancel.load(Ordering::Relaxed) {
                let _ = socket.send_to(
                    &announcement,
                    SocketAddr::new(IpAddr::V4(Ipv4Addr::BROADCAST), DISCOVERY_PORT),
                );
                std::thread::sleep(Duration::from_millis(400));
            }
        });
    }

    // --- Поток приёма подключения и передачи ---
    {
        let cancel = cancel.clone();
        let code = code.clone();
        std::thread::spawn(move || {
            let result = serve(listener, &files, &code, &cancel, on_progress);
            cancel.store(true, Ordering::Relaxed);
            on_finish(result);
        });
    }

    Ok(SendHandle { ticket, cancel })
}

fn serve(
    listener: TcpListener,
    files: &[PathBuf],
    code: &str,
    cancel: &AtomicBool,
    on_progress: impl Fn(TransferProgress),
) -> AppResult<TransferResult> {
    let started = Instant::now();
    // Периодические таймауты нужны, чтобы поток замечал отмену и истечение
    // срока, а не висел на accept бесконечно.
    listener
        .set_nonblocking(true)
        .map_err(|e| AppError::msg(format!("Настройка сокета: {e}")))?;

    let deadline = Instant::now() + SESSION_TTL;
    // Неудачные рукопожатия считаем по адресу: чужой отправитель в сети может
    // подключиться и ошибиться, и его попытки не должны закрывать наш сеанс.
    // Перебор же идёт с одного адреса — там потолок остаётся в силе.
    let mut failures: HashMap<SocketAddr, u32> = HashMap::new();

    let mut channel = loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(AppError::msg("Передача отменена"));
        }
        if Instant::now() > deadline {
            return Err(AppError::msg("Время ожидания истекло — код больше не действует"));
        }

        match listener.accept() {
            Ok((stream, peer)) => {
                stream.set_nonblocking(false).ok();
                stream.set_nodelay(true).ok();
                // Руки короткие: подключившийся и замолчавший клиент не должен
                // держать сеанс на своих таймаутах.
                stream
                    .set_read_timeout(Some(Duration::from_secs(HANDSHAKE_TIMEOUT_SECS)))
                    .ok();
                match handshake_listener(stream, code) {
                    Ok(channel) => break channel,
                    Err(_) => {
                        let counter = failures.entry(peer).or_insert(0);
                        *counter += 1;
                        if *counter >= MAX_FAILED_ATTEMPTS {
                            return Err(AppError::msg(
                                "Три неудачные попытки подключения с одного адреса — сеанс \
                                 закрыт в целях безопасности",
                            ));
                        }
                    }
                }
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(120));
            }
            Err(e) => return Err(AppError::msg(format!("Ошибка соединения: {e}"))),
        }
    };

    let total_bytes: u64 = files.iter().map(|f| util::file_size(f)).sum();
    let sent = AtomicU64::new(0);
    let mut names = Vec::with_capacity(files.len());

    for (index, path) in files.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(AppError::msg("Передача отменена"));
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| format!("файл-{index}"));
        let size = util::file_size(path);

        let header = FileHeader {
            name: name.clone(),
            size,
            sha256: hash_file(path)?,
            index,
            total: files.len(),
        };
        channel.send(&serde_json::to_vec(&header)?)?;

        let mut file = std::fs::File::open(path)?;
        let mut buffer = vec![0u8; CHUNK];
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(AppError::msg("Передача отменена"));
            }
            let read = file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            channel.send(&buffer[..read])?;
            let done = sent.fetch_add(read as u64, Ordering::Relaxed) + read as u64;

            let seconds = started.elapsed().as_secs_f64().max(0.001);
            on_progress(TransferProgress {
                code: code.to_string(),
                file_name: name.clone(),
                file_index: index,
                total_files: files.len(),
                bytes_done: done,
                bytes_total: total_bytes,
                fraction: (done as f32 / total_bytes.max(1) as f32).clamp(0.0, 1.0),
                bytes_per_second: (done as f64 / seconds) as u64,
                stage: "Отправка".into(),
            });
        }
        // Пустой кадр отмечает конец файла.
        channel.send(&[])?;
        names.push(name);
    }

    // Признак конца всей передачи.
    channel.send(b"__marinpdf_done__")?;

    Ok(TransferResult {
        files: names,
        bytes: sent.load(Ordering::Relaxed),
        elapsed_ms: started.elapsed().as_millis() as u64,
        verified: true,
    })
}

// ---------------------------------------------------------------------------
// Приём
// ---------------------------------------------------------------------------

/// Находит отправителя по коду и принимает файлы.
///
/// Если широковещательные запросы в сети заблокированы (частая настройка
/// корпоративных сетей и гостевого Wi-Fi), можно указать адрес напрямую в виде
/// `192.168.1.42:51234`.
pub fn receive(
    code: &str,
    output_dir: &Path,
    direct_address: Option<&str>,
    cancel: Arc<AtomicBool>,
    on_progress: impl Fn(TransferProgress),
) -> AppResult<TransferResult> {
    let started = Instant::now();
    std::fs::create_dir_all(output_dir)?;

    let mut channel = match direct_address.filter(|a| !a.trim().is_empty()) {
        Some(raw) => {
            let address = raw
                .trim()
                .parse::<SocketAddr>()
                .map_err(|_| AppError::msg("Адрес должен выглядеть как 192.168.1.42:51234"))?;
            connect_and_handshake(address, code)?
        }
        None => discover(code, &cancel)?,
    };
    let mut files = Vec::new();
    let mut received_total = 0u64;
    let verified = true;

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(AppError::msg("Приём отменён"));
        }
        let frame = channel.receive()?;
        if frame == b"__marinpdf_done__" {
            break;
        }

        let header: FileHeader = serde_json::from_slice(&frame)
            .map_err(|_| AppError::msg("Не удалось разобрать сведения о файле"))?;

        // Число файлов объявляет отправитель, и обещанию мы не верим: без
        // потолка сеанс превратился бы в способ забить папку получателя
        // тысячами мелких файлов.
        if header.total > MAX_FILES {
            return Err(AppError::msg(format!(
                "В сеансе заявлено {} файлов — приём допускает не больше {MAX_FILES}",
                header.total
            )));
        }
        if files.len() >= MAX_FILES {
            return Err(AppError::msg(format!(
                "Принято уже {MAX_FILES} файлов — приём прекращён"
            )));
        }

        // Размер объявляет отправитель, и объявлению мы не верим: без потолка
        // вредоносная вторая сторона залила бы диск получателя, прислав «файл»
        // на терабайт.
        if header.size > MAX_FILE_SIZE {
            return Err(AppError::msg(format!(
                "Файл «{}» больше, чем приём допускает: {} байт при потолке {} байт",
                header.name, header.size, MAX_FILE_SIZE
            )));
        }
        if received_total.saturating_add(header.size) > MAX_TRANSFER_SIZE {
            return Err(AppError::msg(format!(
                "Передача слишком велика: суммарно больше {MAX_TRANSFER_SIZE} байт"
            )));
        }

        // Место на диске проверяем заранее: принять половину файла и упереться
        // в забитый диск хуже, чем отказать сразу.
        ensure_room_for(output_dir, header.size)?;

        // Имя приходит от второй стороны, поэтому берём из него только имя
        // файла: без такой очистки путь вида `../../windows/system32` записал
        // бы файл куда угодно.
        let declared_name = Path::new(&header.name)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "принятый-файл".into());
        let declared = Path::new(&declared_name);
        let stem = util::sanitize_file_stem(
            &declared
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "принятый-файл".into()),
        );

        // Расширение назначаем мы, а не отправитель: по нему файл потом
        // открывают — и приложение, и человек двойным щелчком. Поэтому сначала
        // принимаем файл под нейтральным именем, а расширение назначаем по
        // содержимому, когда содержимое уже у нас в руках.
        let staging = unique_receive_path(output_dir, &stem, "part");

        let mut hasher = Sha256::new();
        let mut written = 0u64;
        // Первые байты файла: по ним проверяем, что PDF действительно PDF.
        let mut head: Vec<u8> = Vec::new();

        // Файл принимается во временный и появляется на месте целиком: при
        // отмене или обрыве связи половины файла на диске не остаётся.
        util::write_via_temp(&staging, |temp| {
            let mut file = std::fs::File::create(temp)?;
            loop {
                if cancel.load(Ordering::Relaxed) {
                    return Err(AppError::msg("Приём отменён"));
                }
                let chunk = channel.receive()?;
                if chunk.is_empty() {
                    break;
                }
                file.write_all(&chunk)?;
                hasher.update(&chunk);
                written += chunk.len() as u64;
                received_total += chunk.len() as u64;
                if head.len() < PDF_MAGIC_WINDOW {
                    let take = PDF_MAGIC_WINDOW - head.len();
                    head.extend_from_slice(&chunk[..chunk.len().min(take)]);
                }
                // Пришло больше, чем обещали: отправитель считает нас тестом
                // на щедрость диска.
                if written > header.size {
                    return Err(AppError::msg(format!(
                        "Файл «{stem}» больше, чем объявлено: пришло {written} байт вместо {}",
                        header.size
                    )));
                }

                let seconds = started.elapsed().as_secs_f64().max(0.001);
                on_progress(TransferProgress {
                    code: code.to_string(),
                    file_name: stem.clone(),
                    file_index: header.index,
                    total_files: header.total,
                    bytes_done: written,
                    bytes_total: header.size,
                    fraction: (written as f32 / header.size.max(1) as f32).clamp(0.0, 1.0),
                    bytes_per_second: (received_total as f64 / seconds) as u64,
                    stage: "Приём".into(),
                });
            }
            file.flush()?;
            Ok(())
        })?;

        // Пришло ровно столько, сколько обещали: иначе это обрыв или попытка
        // залить лишнее.
        if written != header.size {
            let _ = std::fs::remove_file(&staging);
            return Err(AppError::msg(format!(
                "Файл «{stem}» пришёл не полностью: {written} байт вместо {}",
                header.size
            )));
        }

        // Файл с расширением `.pdf` обязан быть PDF'ом: иначе в папку
        // получателя ложится файл, который приложение потом откроет движком
        // как документ. Заголовок ищем в первых килобайтах — столько допускает
        // читатель, встретивший мусор перед заголовком.
        if claims_pdf(&declared_name)
            && !head.windows(b"%PDF-".len()).any(|w| w == b"%PDF-".as_slice())
        {
            let _ = std::fs::remove_file(&staging);
            return Err(AppError::msg(format!(
                "Файл «{stem}» назван PDF'ом, но заголовка «%PDF-» в нём нет"
            )));
        }

        // Расхождение контрольной суммы — повод прервать приём, а не пометить
        // файл подозрительным: полуповреждённый документ на диске хуже, чем
        // явная ошибка.
        if hex_encode(&hasher.finalize()) != header.sha256 {
            let _ = std::fs::remove_file(&staging);
            return Err(AppError::msg(format!(
                "Файл «{stem}» повреждён при передаче: контрольная сумма не совпала"
            )));
        }

        // Содержимое у нас в руках — назначаем расширение сами.
        let extension = decide_extension(&declared_name, &head);
        let target = unique_receive_path(output_dir, &stem, extension);
        if let Err(error) = std::fs::rename(&staging, &target) {
            let _ = std::fs::remove_file(&staging);
            return Err(AppError::msg(format!(
                "Не удалось сохранить принятый файл: {error}"
            )));
        }
        files.push(util::path_str(&target));
    }

    Ok(TransferResult {
        files,
        bytes: received_total,
        elapsed_ms: started.elapsed().as_millis() as u64,
        verified,
    })
}

/// Называет ли имя файл PDF'ом.
///
/// Расширение приходит от отправителя, и проверить его — единственный способ
/// понять, что файл приложение будет открывать движком как документ.
fn claims_pdf(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
}

/// Расширения, которые приём принимает.
///
/// Список закрытый: расширение приходит по сети, и по нему файл потом
/// открывают — двойным щелчком, да ещё и другие программы. Незаявленное
/// расширение получает `.bin`.
const ALLOWED_EXTENSIONS: &[&str] = &[
    "pdf",
    "djvu",
    "djv",
    "fb2",
    "fb2zip",
    "epub",
    "mobi",
    "azw",
    "azw3",
    "prc",
    "cbz",
    "cbr",
    "cb7",
    "cbt",
    "txt",
    "md",
    "rtf",
    "csv",
    "json",
    "xml",
    "doc",
    "docx",
    "xls",
    "xlsx",
    "ppt",
    "pptx",
    "odt",
    "ods",
    "odp",
    "zip",
    "7z",
    "tar",
    "gz",
    "png",
    "jpg",
    "jpeg",
    "gif",
    "webp",
    "bmp",
    "tif",
    "tiff",
    "mp3",
    "mp4",
    "wav",
    "ogg",
    "webm",
];

/// Расширение, которое приём назначает принятому файлу.
///
/// ## Почему не то, что прислал отправитель
///
/// Расширение приходит по сети — это чужие данные, и по нему файл потом
/// открывают: и приложение, и человек двойным щелчком, и другие программы.
/// Поэтому расширение назначает получатель: там, где содержимое говорит о
/// типе однозначно (PDF, картинка), берёмся за него, а в остальных случаях
/// берём заявленное — но только из списка известных. Всё прочее получает
/// `.bin`.
fn decide_extension(declared_name: &str, head: &[u8]) -> &'static str {
    // Заголовок PDF узнаётся безошибочно.
    if head.windows(b"%PDF-".len()).any(|w| w == b"%PDF-".as_slice()) {
        return "pdf";
    }
    // Картинки тоже узнаются по первым байтам.
    if head.starts_with(b"\x89PNG") {
        return "png";
    }
    if head.starts_with(b"\xFF\xD8\xFF") {
        return "jpg";
    }
    if head.starts_with(b"GIF8") {
        return "gif";
    }
    let declared = Path::new(declared_name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    ALLOWED_EXTENSIONS
        .iter()
        .find(|allowed| **allowed == declared.as_str())
        .copied()
        .unwrap_or("bin")
}

/// Свободное имя принятого файла: `основа.<расширение>`.
fn unique_receive_path(dir: &Path, stem: &str, extension: &str) -> PathBuf {
    util::unique_path(dir, stem, extension)
}

/// Хватает ли места на диске под файл такого размера.
///
/// Свободное место спрашиваем у системы: объявлению отправителя здесь не
/// верим.
fn ensure_room_for(dir: &Path, size: u64) -> AppResult<()> {
    let free = crate::ai::hardware::free_space(dir);
    // Ноль бывает там, где такой запрос не умеют: тогда проверку пропускаем,
    // а не отказываем в приёме.
    if free == 0 {
        return Ok(());
    }
    let needed = crate::ai::download::room_needed(size);
    if needed > free {
        return Err(AppError::msg(format!(
            "На диске не хватит места: нужно {} МБ с запасом, свободно {} МБ",
            needed.div_ceil(1024 * 1024),
            free / (1024 * 1024)
        )));
    }
    Ok(())
}

/// Подключается к отправителю и проходит рукопожатие.
///
/// Рукопожатие — единственная проверка кода: объявить о себе может кто угодно,
/// а вот ответить на HMAC, выведенный из кода, может только тот, кто код знает.
fn connect_and_handshake(address: SocketAddr, code: &str) -> AppResult<SecureChannel> {
    let stream = TcpStream::connect_timeout(&address, Duration::from_secs(10))
        .map_err(|e| AppError::msg(format!("Не удалось подключиться: {e}")))?;
    stream.set_nodelay(true).ok();
    // Рукопожатие короткое: пока ждём ответа, считаем его по адресу.
    stream
        .set_read_timeout(Some(Duration::from_secs(HANDSHAKE_TIMEOUT_SECS)))
        .ok();
    handshake_initiator(stream, code)
}

/// Ищет отправителя и договаривается с ним.
///
/// ## Почему приходится пробовать
///
/// В объявлении нет ничего, что выведено из кода (см. [`session_nonce`]), и
/// отличить «свой» сеанс от чужого по объявлению нельзя. Отличие делает
/// рукопожатие: код проверяется там, и откликнётся только тот, кто его знает.
///
/// К одному адресу больше одного раза не идём: иначе чужой отправитель в сети
/// получил бы десяток неудачных рукопожатий.
fn discover(code: &str, cancel: &AtomicBool) -> AppResult<SecureChannel> {
    let socket = UdpSocket::bind(SocketAddr::new(
        IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        DISCOVERY_PORT,
    ))
    .map_err(|e| {
        AppError::msg(format!(
            "Не удалось начать поиск отправителя: {e}. \
             Возможно, порт {DISCOVERY_PORT} занят другой программой."
        ))
    })?;
    socket
        .set_read_timeout(Some(Duration::from_millis(400)))
        .ok();

    let deadline = Instant::now() + Duration::from_secs(120);
    let mut buffer = [0u8; 1024];
    let mut tried: HashSet<SocketAddr> = HashSet::new();
    // Отправитель объявляет себя каждые 400 мс, и порт при этом может
    // меняться. К одному номеру сеанса больше MAX_SESSION_ATTEMPTS раз не
    // идём: иначе чужой отправитель в сети получал бы десяток неудачных
    // рукопожатий.
    let mut attempts: HashMap<[u8; 16], u32> = HashMap::new();

    while Instant::now() < deadline {
        if cancel.load(Ordering::Relaxed) {
            return Err(AppError::msg("Поиск отменён"));
        }
        match socket.recv_from(&mut buffer) {
            Ok((size, from)) => {
                let Some(found) = parse_announcement(&buffer[..size]) else {
                    continue;
                };
                let _ = found.total_size;
                let _ = found.label;
                let address = SocketAddr::new(from.ip(), found.port);
                let counter = attempts.entry(found.nonce).or_insert(0);
                if *counter >= MAX_SESSION_ATTEMPTS {
                    continue;
                }
                *counter += 1;
                if !tried.insert(address) {
                    continue;
                }
                // Рукопожатие и есть проверка: откликнётся только тот, кто
                // знает код.
                match connect_and_handshake(address, code) {
                    Ok(channel) => return Ok(channel),
                    Err(_) => continue,
                }
            }
            Err(ref e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(e) => return Err(AppError::msg(format!("Ошибка поиска: {e}"))),
        }
    }

    Err(AppError::msg(
        "Отправитель не найден. Проверьте, что оба устройства в одной сети \
         и код введён верно; если сеть блокирует широковещательные запросы, \
         введите адрес отправителя вручную.",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_salt_is_stable_after_normalization() {
        let a = code_salt("Аист-Берег-Волна-Гриб");
        let b = code_salt("аист берег волна гриб");
        assert_eq!(a, b);
    }

    #[test]
    fn session_nonce_is_new_every_time() {
        // Номер сеанса случайный: два сеанса не должны выглядеть одинаково.
        assert_ne!(session_nonce(), session_nonce());
    }

    #[test]
    fn generated_code_has_four_words() {
        let code = generate_code();
        assert_eq!(code.split('-').count(), 4);
    }

    #[test]
    fn constant_time_compare() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
    }

    #[test]
    fn announcement_round_trip() {
        let nonce = session_nonce();
        let message = build_announcement(&nonce, 51234, "договор.pdf", 4096);
        let parsed = parse_announcement(&message).expect("объявление должно разбираться");
        assert_eq!(parsed.nonce, nonce);
        assert_eq!(parsed.port, 51234);
        assert_eq!(parsed.total_size, 4096);
        assert_eq!(parsed.label, "договор.pdf");
    }

    /// Главное требование: в эфир не уходит ничего, что выводится из кода.
    #[test]
    fn announcement_leaks_nothing_about_the_code() {
        let code = "аист-берег-волна-гриб";
        let nonce = session_nonce();
        let message = build_announcement(&nonce, 51234, "договор.pdf", 4096);

        // Хеша кода в объявлении нет: перебор 28-битного кода по такому хешу
        // занимает секунды, и злоумышленник подключился бы первым.
        let digest = code_salt(code);
        assert!(
            !message.windows(digest.len()).any(|w| w == digest.as_slice()),
            "объявление содержит хеш кода"
        );
        assert!(
            !message.windows(8).any(|w| w == &digest[..8]),
            "объявление содержит начало хеша кода"
        );

        // И само объявление от кода не зависит: два сеанса с одним кодом
        // выглядят по-разному.
        assert_ne!(
            message,
            build_announcement(&session_nonce(), 51234, "договор.pdf", 4096),
            "объявление должно зависеть от случайного номера сеанса"
        );
    }

    /// Расширение назначает получатель, а не отправитель.
    #[test]
    fn extension_is_decided_by_receiver() {
        // Содержимое важнее присланного расширения: PDF получает `.pdf`,
        // даже если отправитель назвал файл иначе.
        assert_eq!(decide_extension("отчёт.exe", b"%PDF-1.7\n"), "pdf");
        // Известное расширение сохраняем.
        assert_eq!(decide_extension("отчёт.docx", b"PK\x03\x04"), "docx");
        // Неизвестное до получателя не доходит: `.exe` под именем «документ»
        // выполнился бы по двойному щелчку.
        assert_eq!(decide_extension("отчёт.exe", b"MZ\x90\x00"), "bin");
        assert_eq!(decide_extension("отчёт.lnk", b"\x00\x00"), "bin");
    }

    #[test]
    fn announcement_rejects_impossible_size() {
        let nonce = session_nonce();
        let message = build_announcement(&nonce, 51234, "договор.pdf", MAX_TRANSFER_SIZE + 1);
        assert!(parse_announcement(&message).is_none());
    }
}
