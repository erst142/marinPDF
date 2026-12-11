#!/usr/bin/env node
/**
 * Сторож синхронизации типов: `src/api/types.ts` ↔ serde-структуры ядра и
 * `src/api/client.ts` ↔ команды `#[tauri::command]`.
 *
 * Зачем. `types.ts` — зеркало, которое правят руками, и компилятор его с
 * ядром не сверяет. Поле-призрак (`BatesOptions.startAt` при `start` в Rust)
 * TypeScript пропустит, serde молча выбросит, и нумерация начнётся с единицы —
 * без единой ошибки. Ловить такое должен инструмент, а не случай.
 *
 * Как. Rust разбирается простым токенизатором (`cargo` не нужен — сторож
 * работает за доли секунды и в `npm run lint`), TypeScript — компилятором
 * `typescript`, который и так стоит ради `tsc`. Пары «тип TS ↔ тип Rust»
 * выводятся из сигнатур команд: что именно уходит в `invoke` и что приходит
 * обратно. По совпадению имён сопоставляется только то, до чего граф команд не
 * дотянулся, — полезная нагрузка событий и общие кирпичики.
 *
 * Что считается ошибкой (код выхода 1):
 *   * поле есть в TS, но нет в ядре — призрак, serde его выбросит;
 *   * поле есть в ядре, но нет в TS;
 *   * значение перечисления есть в TS, но нет в ядре, и наоборот — для того,
 *     что ядро отдаёт;
 *   * несовпадение рода типа (строка против числа, массив против объекта);
 *   * команда, аргумент или событие, которых нет на другой стороне, и
 *     команда без регистрации в `generate_handler!`;
 *   * код ошибки `CoreError` без пары в `AppError::code`;
 *   * тип из `types.ts`, у которого нет пары в ядре и нет записи в `TS_ONLY`;
 *   * переименование, не объявленное в `RENAMED`.
 * Предупреждения (код выхода 0) — обязательность и `null`, где одна сторона
 * может не прислать то, чего ждёт другая, и команда, которую интерфейс не
 * вызывает. TS строже ядра — не предупреждение: обязательное в TS поле с
 * `#[serde(default)]` в Rust — обычное дело, интерфейс просто всегда его шлёт.
 *
 * Сознательные расхождения — в списках ниже, каждое с причиной.
 *
 * Запуск: `node scripts/check-types-sync.mjs` (входит в `npm run lint`);
 * `--pairs` дополнительно печатает, что с чем сопоставлено.
 */

import { readFileSync, readdirSync } from 'node:fs';
import { dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const RUST_DIR = join(ROOT, 'src-tauri', 'src');
const TYPES_TS = join(ROOT, 'src', 'api', 'types.ts');
const CLIENT_TS = join(ROOT, 'src', 'api', 'client.ts');
const COMMANDS_RS = join(RUST_DIR, 'commands.rs');
const LIB_RS = join(RUST_DIR, 'lib.rs');
const ERROR_RS = join(RUST_DIR, 'error.rs');

// ---------------------------------------------------------------------------
// Исключения. Каждое — с причиной: молчаливое исключение ничем не лучше
// молчаливого расхождения.
// ---------------------------------------------------------------------------

/**
 * Сознательные переименования: имя в TS → тип ядра (`модуль::Имя`).
 *
 * Пары находятся сами — по сигнатурам команд, — а список нужен, чтобы
 * расхождение имён было решением, а не случайностью: новая пара с разными
 * именами без записи здесь — ошибка.
 */
const RENAMED = new Map([
  // Зона цензуры: номер листа плюс рамка в системе PDF. В интерфейсе рамок
  // несколько (`MarkupRect`, `ViewRect` — в координатах экрана), и голое
  // `PageRect` читалось бы как ещё одна из них.
  ['PageRectSelection', { rust: 'ops::privacy::PageRect' }],
  // Формат результата `pdf_to_images`. Голое `ImageFormat` в интерфейсе
  // путалось бы с форматом входных картинок — у сканера он строкой.
  ['OutputImageFormat', { rust: 'ops::convert_from::ImageFormat' }],
  // `MarkupItem` в интерфейсе — штрих на наложении (`app/markup.tsx`), со
  // своим `id` и признаком «уже записан»; в ядро уходит его выжимка.
  ['MarkupPayload', { rust: 'ops::annotate::MarkupItem' }],
  // Имя ядра — из WinRT (`AvailableRecognizerLanguages`); в интерфейсе язык
  // общий для обоих движков распознавания.
  ['OcrLanguageInfo', { rust: 'winocr::RecognizerLanguage' }],
  // Внешние ресурсы книги: в TypeScript имя говорит, что это ресурсы книги,
  // а в Rust — просто `External` в модуле `book::external`.
  ['BookExternalResource', { rust: 'book::external::External' }],
  ['BookExternalFetched', { rust: 'book::external::Fetched' }],
  // QR-код, найденный на странице: в TypeScript имя говорит, что это код, а в
  // Rust — просто `QrHit` в модуле `ops::qr`.
  ['QrCodeHit', { rust: 'ops::qr::QrHit' }],
  // Ссылка, которую ставят по контуру найденного кода. В ядре она живёт
  // рядом с остальными ссылками, и имя там общее, — а в интерфейсе она
  // только про коды.
  ['QrLinkItem', { rust: 'ops::links::LinkItem' }],
  // Состояние кэша книг: в TypeScript имя говорит, о чём речь, а в Rust это
  // просто `BookCacheInfo` рядом с командами.
  ['BookCacheInfo', { rust: 'commands::BookCacheInfo' }],
]);

/**
 * Приставки пространства имён. В Rust тип живёт в модуле и его имени не
 * повторяет (`ai::ModelCard`), а в `types.ts` пространство имён одно, и модуль
 * переезжает в приставку (`AiModelCard`). Это соглашение, а не
 * переименование: в `RENAMED` такие пары не записываются.
 */
const PREFIXES = [
  ['ai', 'Ai'],
  ['scan', 'Scan'],
  ['scan', 'Scanner'],
  ['ops::ocr', 'Ocr'],
  ['nmt', 'Translation'],
  ['ops::translate', 'Translated'],
];

/**
 * Типы `types.ts`, у которых нет serde-двойника, и почему.
 */
const TS_ONLY = new Map([
  // `AppError` сериализуется руками (`impl Serialize` в `error.rs`); коды
  // ошибок сверяются отдельно, по `AppError::code`.
  ['CoreError', 'сериализуется руками; коды сверяет checkErrorCodes'],
  // Ядро собирает его через `serde_json::json!` прямо в `p2p_send`
  // (`commands.rs`): структуры, с которой можно сверить, нет.
  ['TransferFinished', 'собирается json! в commands.rs'],
]);

// ---------------------------------------------------------------------------
// Отчёт
// ---------------------------------------------------------------------------

const errors = [];
const warnings = [];

function rel(file) {
  return relative(ROOT, file).replace(/\\/g, '/');
}

function report(list, at, subject, text) {
  list.push({ at, subject, text });
}

// ---------------------------------------------------------------------------
// Rust: токенизатор
// ---------------------------------------------------------------------------
//
// Регулярками по исходнику нельзя: в строках бывают скобки и запятые, в
// комментариях — целые примеры кода, а `'a` бывает и временем жизни, и
// началом литерала. Токенизатор знает ровно столько синтаксиса, сколько нужно,
// чтобы скобки считались правильно.

const RAW_STRING = /(?:b|c)?r(#*)"/y;
const IDENT = /(?:r#)?[A-Za-z_][A-Za-z0-9_]*/y;
const NUMBER = /[0-9][0-9A-Za-z_]*(?:\.[0-9][0-9A-Za-z_]*)?/y;

function tokenizeRust(src) {
  const out = [];
  const n = src.length;
  let i = 0;
  let line = 1;
  const countLines = (from, to) => {
    for (let k = from; k < to; k++) if (src.charCodeAt(k) === 10) line++;
  };
  while (i < n) {
    const c = src[i];
    if (c === '\n') {
      line++;
      i++;
      continue;
    }
    if (c === ' ' || c === '\t' || c === '\r') {
      i++;
      continue;
    }
    if (c === '/' && src[i + 1] === '/') {
      while (i < n && src[i] !== '\n') i++;
      continue;
    }
    if (c === '/' && src[i + 1] === '*') {
      // Блочные комментарии в Rust вкладываются.
      let depth = 1;
      const from = i;
      i += 2;
      while (i < n && depth > 0) {
        if (src[i] === '/' && src[i + 1] === '*') {
          depth++;
          i += 2;
        } else if (src[i] === '*' && src[i + 1] === '/') {
          depth--;
          i += 2;
        } else i++;
      }
      countLines(from, i);
      continue;
    }
    RAW_STRING.lastIndex = i;
    let m = RAW_STRING.exec(src);
    if (m) {
      const close = '"' + m[1];
      const start = i + m[0].length;
      let end = src.indexOf(close, start);
      if (end < 0) end = n;
      out.push({ t: 'str', v: src.slice(start, end), line });
      countLines(i, end);
      i = end + close.length;
      continue;
    }
    if (c === '"' || ((c === 'b' || c === 'c') && src[i + 1] === '"')) {
      const at = line;
      let j = c === '"' ? i + 1 : i + 2;
      const start = j;
      while (j < n && src[j] !== '"') j += src[j] === '\\' ? 2 : 1;
      out.push({ t: 'str', v: src.slice(start, j), line: at });
      countLines(i, j);
      i = j + 1;
      continue;
    }
    if (c === "'" || (c === 'b' && src[i + 1] === "'")) {
      const q = c === "'" ? i : i + 1;
      if (src[q + 1] === '\\') {
        let j = q + 2;
        while (j < n && src[j] !== "'") j++;
        out.push({ t: 'char', v: src.slice(q + 1, j), line });
        i = j + 1;
        continue;
      }
      const cp = src.codePointAt(q + 1);
      const width = cp > 0xffff ? 2 : 1;
      if (src[q + 1 + width] === "'") {
        out.push({ t: 'char', v: src.slice(q + 1, q + 1 + width), line });
        i = q + 2 + width;
        continue;
      }
      if (c === "'") {
        // Время жизни: `'a`, `'_`, `'static`.
        let j = q + 1;
        while (j < n && /\w/.test(src[j])) j++;
        out.push({ t: 'life', v: src.slice(q, j), line });
        i = j;
        continue;
      }
    }
    IDENT.lastIndex = i;
    m = IDENT.exec(src);
    if (m) {
      out.push({ t: 'ident', v: m[0].replace(/^r#/, ''), line });
      i += m[0].length;
      continue;
    }
    NUMBER.lastIndex = i;
    m = NUMBER.exec(src);
    if (m) {
      out.push({ t: 'num', v: m[0], line });
      i += m[0].length;
      continue;
    }
    const two = src.slice(i, i + 2);
    if (two === '::' || two === '->' || two === '=>') {
      out.push({ t: 'punct', v: two, line });
      i += 2;
      continue;
    }
    out.push({ t: 'punct', v: c, line });
    i++;
  }
  return out;
}

const OPEN = { '(': ')', '[': ']', '{': '}' };

/** Индекс скобки, закрывающей ту, что стоит на `at`. Угловые не считаются. */
function matchClose(toks, at) {
  const stack = [];
  for (let k = at; k < toks.length; k++) {
    const v = toks[k].t === 'punct' ? toks[k].v : null;
    if (v && OPEN[v]) stack.push(OPEN[v]);
    else if (v && (v === ')' || v === ']' || v === '}')) {
      stack.pop();
      if (stack.length === 0) return k;
    }
  }
  return toks.length - 1;
}

/** Индекс сразу за угловыми скобками, открытыми на `at`. */
function skipAngles(toks, at) {
  let depth = 0;
  for (let k = at; k < toks.length; k++) {
    const v = toks[k].v;
    if (toks[k].t !== 'punct') continue;
    if (v === '<') depth++;
    else if (v === '>') {
      depth--;
      if (depth === 0) return k + 1;
    } else if (OPEN[v]) k = matchClose(toks, k);
  }
  return toks.length;
}

/** Делит токены по разделителю верхнего уровня — с учётом всех скобок, включая угловые. */
function splitTop(toks, sep) {
  const parts = [];
  let cur = [];
  let angle = 0;
  for (let k = 0; k < toks.length; k++) {
    const tok = toks[k];
    if (tok.t === 'punct') {
      if (OPEN[tok.v]) {
        const end = matchClose(toks, k);
        cur.push(...toks.slice(k, end + 1));
        k = end;
        continue;
      }
      if (tok.v === '<') angle++;
      else if (tok.v === '>') angle--;
      else if (tok.v === sep && angle === 0) {
        parts.push(cur);
        cur = [];
        continue;
      }
    }
    cur.push(tok);
  }
  if (cur.length) parts.push(cur);
  return parts;
}

// ---------------------------------------------------------------------------
// Rust: атрибуты и типы
// ---------------------------------------------------------------------------

/** `#[путь(аргументы)]` → `{ name, args }`; аргументы — токены внутри скобок. */
function parseAttr(tt) {
  const path = [];
  let k = 0;
  while (k < tt.length && tt[k].t === 'ident') {
    path.push(tt[k].v);
    k++;
    if (tt[k]?.v === '::') k++;
    else break;
  }
  let args = null;
  if (tt[k]?.v === '(') args = tt.slice(k + 1, matchClose(tt, k));
  return { name: path.join('::'), args };
}

/** Список мета-элементов: `key`, `key = "…"`, `key(…)`. */
function parseMetaList(tt) {
  return splitTop(tt ?? [], ',')
    .filter((p) => p.length)
    .map((p) => {
      const key = p[0].v;
      if (p[1]?.v === '=') return { key, value: p[2]?.v };
      if (p[1]?.v === '(') return { key, nested: parseMetaList(p.slice(2, matchClose(p, 1))) };
      return { key };
    });
}

function serdeMetas(attrs) {
  return attrs.filter((a) => a.name === 'serde').flatMap((a) => parseMetaList(a.args));
}

function metaValue(metas, key) {
  const m = metas.find((x) => x.key === key);
  if (!m) return undefined;
  if (m.value !== undefined) return m.value;
  // `rename_all(serialize = "…", deserialize = "…")` — для сверки хватит одного.
  if (m.nested) return m.nested.find((x) => x.key === 'serialize')?.value ?? m.nested[0]?.value;
  return true;
}

function hasMeta(metas, key) {
  return metas.some((x) => x.key === key);
}

function derivesOf(attrs) {
  const out = new Set();
  for (const a of attrs) {
    if (a.name !== 'derive') continue;
    for (const part of splitTop(a.args ?? [], ',')) {
      const idents = part.filter((x) => x.t === 'ident');
      if (idents.length) out.add(idents[idents.length - 1].v);
    }
  }
  return out;
}

/** Тип Rust → дерево: путь с аргументами, кортеж, массив, `()`. */
function parseRustType(tt) {
  let k = 0;
  while (
    tt[k] &&
    (tt[k].v === '&' || tt[k].t === 'life' || tt[k].v === 'mut' || tt[k].v === 'dyn' || tt[k].v === 'impl')
  )
    k++;
  const t = tt[k];
  if (!t) return { kind: 'unknown' };
  if (t.v === '(') {
    const inner = tt.slice(k + 1, matchClose(tt, k));
    const parts = splitTop(inner, ',').filter((p) => p.length);
    return parts.length ? { kind: 'tuple', elems: parts.map(parseRustType) } : { kind: 'unit' };
  }
  if (t.v === '[') {
    const inner = tt.slice(k + 1, matchClose(tt, k));
    const parts = splitTop(inner, ';');
    return { kind: 'array', elem: parseRustType(parts[0] ?? []), fixed: parts.length > 1 };
  }
  const segs = [];
  let args = [];
  while (k < tt.length) {
    if (tt[k].v === '::') {
      k++;
      continue;
    }
    if (tt[k].t !== 'ident') break;
    segs.push(tt[k].v);
    k++;
    if (tt[k]?.v === '<') {
      const end = skipAngles(tt, k);
      args = splitTop(tt.slice(k + 1, end - 1), ',')
        .filter((p) => p.length && p[0].t !== 'life')
        .map(parseRustType);
      k = end;
    }
    if (tt[k]?.v !== '::') break;
  }
  if (!segs.length) return { kind: 'unknown' };
  return { kind: 'path', segs, name: segs[segs.length - 1], args };
}

function rustTypeText(ty) {
  switch (ty.kind) {
    case 'path':
      return ty.name + (ty.args.length ? `<${ty.args.map(rustTypeText).join(', ')}>` : '');
    case 'tuple':
      return `(${ty.elems.map(rustTypeText).join(', ')})`;
    case 'array':
      return `[${rustTypeText(ty.elem)}]`;
    case 'unit':
      return '()';
    default:
      return '?';
  }
}

// ---------------------------------------------------------------------------
// Rust: элементы файла
// ---------------------------------------------------------------------------

function moduleOf(file) {
  const parts = relative(RUST_DIR, file).replace(/\\/g, '/').replace(/\.rs$/, '').split('/');
  if (parts[parts.length - 1] === 'mod') parts.pop();
  if (parts.length === 1 && (parts[0] === 'lib' || parts[0] === 'main')) return [];
  return parts;
}

/** `use a::b::{C, D as E}` → имя в файле → полный путь. */
function expandUse(tt, prefix, out) {
  const parts = splitTop(tt, ',');
  for (const part of parts) {
    const segs = [...prefix];
    let k = 0;
    while (k < part.length) {
      const tok = part[k];
      if (tok.v === '::') {
        k++;
        continue;
      }
      if (tok.v === '{') {
        expandUse(part.slice(k + 1, matchClose(part, k)), segs, out);
        break;
      }
      if (tok.v === 'as') {
        const alias = part[k + 1]?.v;
        if (alias && alias !== '_') out.set(alias, segs);
        k = part.length;
        break;
      }
      if (tok.t === 'ident' || tok.v === '*') segs.push(tok.v);
      k++;
      if (k >= part.length) {
        const last = segs[segs.length - 1];
        if (last && last !== '*' && last !== 'self') out.set(last, segs);
        else if (last === 'self') out.set(segs[segs.length - 2], segs.slice(0, -1));
      }
    }
  }
}

function parseNamedFields(body) {
  const fields = [];
  for (const part of splitTop(body, ',')) {
    const attrs = [];
    let k = 0;
    while (part[k]?.v === '#' && part[k + 1]?.v === '[') {
      const end = matchClose(part, k + 1);
      attrs.push(parseAttr(part.slice(k + 2, end)));
      k = end + 1;
    }
    if (part[k]?.v === 'pub') {
      k++;
      if (part[k]?.v === '(') k = matchClose(part, k) + 1;
    }
    const name = part[k];
    if (!name || name.t !== 'ident' || part[k + 1]?.v !== ':') continue;
    fields.push({
      name: name.v,
      line: name.line,
      serde: serdeMetas(attrs),
      type: parseRustType(part.slice(k + 2)),
    });
  }
  return fields;
}

function parseVariant(part) {
  const attrs = [];
  let k = 0;
  while (part[k]?.v === '#' && part[k + 1]?.v === '[') {
    const end = matchClose(part, k + 1);
    attrs.push(parseAttr(part.slice(k + 2, end)));
    k = end + 1;
  }
  const name = part[k];
  if (!name || name.t !== 'ident') return null;
  const v = { name: name.v, line: name.line, serde: serdeMetas(attrs), shape: 'unit', fields: [], tuple: [] };
  const next = part[k + 1];
  if (next?.v === '{') {
    v.shape = 'named';
    v.fields = parseNamedFields(part.slice(k + 2, matchClose(part, k + 1)));
  } else if (next?.v === '(') {
    v.shape = 'tuple';
    v.tuple = splitTop(part.slice(k + 2, matchClose(part, k + 1)), ',')
      .filter((p) => p.length)
      .map(parseRustType);
  }
  return v;
}

/**
 * Разбирает файл: serde-структуры и перечисления, псевдонимы `type`, `use`,
 * команды Tauri. Тестовые модули (`#[cfg(test)] mod`) пропускаются: их
 * структуры с ядром интерфейса не разговаривают.
 */
function parseRustFile(file) {
  const toks = tokenizeRust(readFileSync(file, 'utf8'));
  const module = moduleOf(file);
  const items = [];
  const aliases = [];
  const commands = [];
  const uses = new Map();
  const strings = new Set();
  let attrs = [];
  for (const tok of toks) if (tok.t === 'str') strings.add(tok.v);

  let i = 0;
  while (i < toks.length) {
    const t = toks[i];
    if (t.v === '#' && toks[i + 1]?.v === '[') {
      const end = matchClose(toks, i + 1);
      attrs.push(parseAttr(toks.slice(i + 2, end)));
      i = end + 1;
      continue;
    }
    if (t.v === '#' && toks[i + 1]?.v === '!' && toks[i + 2]?.v === '[') {
      i = matchClose(toks, i + 2) + 1;
      continue;
    }
    let j = i;
    if (toks[j].v === 'pub') {
      j++;
      if (toks[j]?.v === '(') j = matchClose(toks, j) + 1;
    }
    const kw = toks[j]?.v;
    const cfgTest = attrs.some(
      (a) => a.name === 'cfg' && (a.args ?? []).some((x) => x.v === 'test'),
    );
    if (kw === 'mod' && cfgTest) {
      let k = j;
      while (k < toks.length && toks[k].v !== '{' && toks[k].v !== ';') k++;
      i = toks[k]?.v === '{' ? matchClose(toks, k) + 1 : k + 1;
      attrs = [];
      continue;
    }
    if (kw === 'use') {
      let k = j + 1;
      while (k < toks.length && toks[k].v !== ';') k = OPEN[toks[k].v] ? matchClose(toks, k) + 1 : k + 1;
      expandUse(toks.slice(j + 1, k), [], uses);
      i = k + 1;
      attrs = [];
      continue;
    }
    if (kw === 'type' && toks[j + 1]?.t === 'ident') {
      const name = toks[j + 1].v;
      let k = j + 2;
      if (toks[k]?.v === '<') k = skipAngles(toks, k);
      if (toks[k]?.v === '=') {
        let e = k + 1;
        while (e < toks.length && toks[e].v !== ';') e++;
        aliases.push({ name, file, module, line: toks[j + 1].line, type: parseRustType(toks.slice(k + 1, e)) });
        i = e + 1;
        attrs = [];
        continue;
      }
    }
    if ((kw === 'struct' || kw === 'enum') && toks[j + 1]?.t === 'ident') {
      const derives = derivesOf(attrs);
      const item = {
        kind: kw,
        name: toks[j + 1].v,
        line: toks[j + 1].line,
        file,
        module,
        ser: derives.has('Serialize'),
        de: derives.has('Deserialize'),
        serde: serdeMetas(attrs),
        shape: 'unit',
        fields: [],
        tuple: [],
        variants: [],
      };
      let k = j + 2;
      if (toks[k]?.v === '<') k = skipAngles(toks, k);
      while (k < toks.length && !['{', '(', ';'].includes(toks[k].v)) k++;
      if (toks[k]?.v === '{') {
        const end = matchClose(toks, k);
        const body = toks.slice(k + 1, end);
        if (kw === 'struct') {
          item.shape = 'named';
          item.fields = parseNamedFields(body);
        } else {
          item.variants = splitTop(body, ',').map(parseVariant).filter(Boolean);
        }
        i = end + 1;
      } else if (toks[k]?.v === '(') {
        const end = matchClose(toks, k);
        item.shape = 'tuple';
        item.tuple = splitTop(toks.slice(k + 1, end), ',')
          .filter((p) => p.length)
          .map((p) => {
            let s = 0;
            if (p[s]?.v === 'pub') {
              s++;
              if (p[s]?.v === '(') s = matchClose(p, s) + 1;
            }
            return parseRustType(p.slice(s));
          });
        i = end + 1;
      } else i = k + 1;
      if (item.ser || item.de) items.push(item);
      attrs = [];
      continue;
    }
    const command = attrs.find((a) => a.name === 'tauri::command' || a.name === 'command');
    if (command) {
      let k = j;
      while (['async', 'const', 'unsafe', 'extern'].includes(toks[k]?.v) || toks[k]?.t === 'str') k++;
      if (toks[k]?.v === 'fn') {
        const name = toks[k + 1];
        let p = k + 2;
        if (toks[p]?.v === '<') p = skipAngles(toks, p);
        const close = matchClose(toks, p);
        const params = splitTop(toks.slice(p + 1, close), ',')
          .filter((x) => x.length)
          .map((x) => {
            const colon = x.findIndex((y) => y.v === ':');
            const pattern = x.slice(0, colon).filter((y) => y.t === 'ident' && y.v !== 'mut');
            return { name: pattern[pattern.length - 1]?.v, type: parseRustType(x.slice(colon + 1)) };
          });
        let ret = { kind: 'unit' };
        let r = close + 1;
        if (toks[r]?.v === '->') {
          let e = r + 1;
          while (e < toks.length && toks[e].v !== '{' && toks[e].v !== 'where') e++;
          ret = parseRustType(toks.slice(r + 1, e));
        }
        const renameAll = metaValue(parseMetaList(command.args), 'rename_all');
        commands.push({ name: name.v, line: name.line, file, params, ret, renameAll });
        i = k + 2;
        attrs = [];
        continue;
      }
    }
    attrs = [];
    i++;
  }
  return { file, module, items, aliases, commands, uses, strings, toks };
}

function rustFiles(dir) {
  const out = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) out.push(...rustFiles(full));
    else if (entry.name.endsWith('.rs')) out.push(full);
  }
  return out;
}

// ---------------------------------------------------------------------------
// serde: имена на проводе
// ---------------------------------------------------------------------------
//
// Повторяет `serde_derive/src/internals/case.rs`: у вариантов исходное имя в
// PascalCase, у полей — в snake_case, и правила для них разные.

function renameVariant(name, rule) {
  switch (rule) {
    case 'lowercase':
      return name.toLowerCase();
    case 'UPPERCASE':
      return name.toUpperCase();
    case 'camelCase':
      return name[0].toLowerCase() + name.slice(1);
    case 'snake_case': {
      let s = '';
      [...name].forEach((ch, k) => {
        if (k > 0 && ch !== ch.toLowerCase()) s += '_';
        s += ch.toLowerCase();
      });
      return s;
    }
    case 'SCREAMING_SNAKE_CASE':
      return renameVariant(name, 'snake_case').toUpperCase();
    case 'kebab-case':
      return renameVariant(name, 'snake_case').replace(/_/g, '-');
    case 'SCREAMING-KEBAB-CASE':
      return renameVariant(name, 'kebab-case').toUpperCase();
    default:
      return name;
  }
}

function renameField(name, rule) {
  switch (rule) {
    case 'UPPERCASE':
    case 'SCREAMING_SNAKE_CASE':
      return name.toUpperCase();
    case 'PascalCase': {
      let s = '';
      let up = true;
      for (const ch of name) {
        if (ch === '_') up = true;
        else {
          s += up ? ch.toUpperCase() : ch;
          up = false;
        }
      }
      return s;
    }
    case 'camelCase': {
      const p = renameField(name, 'PascalCase');
      return p[0].toLowerCase() + p.slice(1);
    }
    case 'kebab-case':
      return name.replace(/_/g, '-');
    case 'SCREAMING-KEBAB-CASE':
      return name.toUpperCase().replace(/_/g, '-');
    default:
      return name;
  }
}

// ---------------------------------------------------------------------------
// Сбор ядра
// ---------------------------------------------------------------------------

const rustParsed = rustFiles(RUST_DIR).map(parseRustFile);
const rustByFile = new Map(rustParsed.map((p) => [p.file, p]));
const rustItems = rustParsed.flatMap((p) => p.items);
const rustAliases = rustParsed.flatMap((p) => p.aliases);
const rustByName = new Map();
for (const item of [...rustItems, ...rustAliases]) {
  if (!rustByName.has(item.name)) rustByName.set(item.name, []);
  rustByName.get(item.name).push(item);
}

function itemPath(item) {
  return [...item.module, item.name].join('::');
}

function itemAt(item) {
  return `${rel(item.file)}:${item.line}`;
}

/** Путь `use`/типа → модуль, к которому он ведёт, относительно файла `from`. */
function absoluteModule(segs, from) {
  const here = rustByFile.get(from)?.module ?? [];
  let base;
  let rest = segs;
  if (segs[0] === 'crate') {
    base = [];
    rest = segs.slice(1);
  } else if (segs[0] === 'super') {
    base = here.slice(0, -1);
    rest = segs.slice(1);
    while (rest[0] === 'super') {
      base = base.slice(0, -1);
      rest = rest.slice(1);
    }
  } else if (segs[0] === 'self') {
    base = here;
    rest = segs.slice(1);
  } else return null;
  return [...base, ...rest];
}

/**
 * Находит объявление типа по имени — с учётом пути, `use` и файла, откуда
 * на него сослались. В ядре есть одноимённые типы в разных модулях
 * (`PageRect`, `BoxRect`), и угадать «первый попавшийся» значило бы сверять
 * не с тем.
 */
function resolveRust(ty, from) {
  const candidates = rustByName.get(ty.name) ?? [];
  if (candidates.length <= 1) return candidates[0] ?? null;
  const byModule = (mod) => candidates.filter((c) => c.module.join('::') === mod.join('::'));
  const bySuffix = (mod) =>
    candidates.filter((c) => mod.length <= c.module.length && c.module.slice(c.module.length - mod.length).join('::') === mod.join('::'));
  if (ty.segs && ty.segs.length > 1) {
    const prefix = ty.segs.slice(0, -1);
    const abs = absoluteModule(prefix, from);
    const hit = abs ? byModule(abs) : bySuffix(prefix);
    if (hit.length === 1) return hit[0];
  }
  const same = candidates.filter((c) => c.file === from);
  if (same.length === 1) return same[0];
  const used = rustByFile.get(from)?.uses.get(ty.name);
  if (used) {
    const prefix = used.slice(0, -1);
    const abs = absoluteModule(prefix, from);
    const hit = abs ? byModule(abs) : bySuffix(prefix);
    if (hit.length === 1) return hit[0];
  }
  // Модуль `foo::Bar` при `use crate::foo` в этом файле.
  if (ty.segs && ty.segs.length > 1) {
    const head = rustByFile.get(from)?.uses.get(ty.segs[0]);
    if (head) {
      const abs = absoluteModule([...head, ...ty.segs.slice(1, -1)], from);
      const hit = abs ? byModule(abs) : [];
      if (hit.length === 1) return hit[0];
    }
  }
  return { ambiguous: candidates };
}

function findRustByPath(path) {
  const segs = path.split('::');
  const name = segs[segs.length - 1];
  const mod = segs.slice(0, -1).join('::');
  return (rustByName.get(name) ?? []).find((c) => c.module.join('::') === mod) ?? null;
}

function inModule(item, mod) {
  const want = mod.split('::');
  return want.every((seg, k) => item.module[k] === seg);
}

/** Имя TS — это имя ядра с приставкой своего модуля (`AiModelCard` ↔ `ai::ModelCard`). */
function prefixedName(tsName, item) {
  return PREFIXES.some(([mod, prefix]) => tsName === prefix + item.name && inModule(item, mod));
}

/** Тёзки в ядре: точное имя, а нет его — имя без приставки модуля. */
function namesakes(tsName) {
  const exact = (rustByName.get(tsName) ?? []).filter((x) => x.kind);
  if (exact.length) return exact;
  const out = [];
  for (const [mod, prefix] of PREFIXES) {
    if (!tsName.startsWith(prefix)) continue;
    for (const item of rustByName.get(tsName.slice(prefix.length)) ?? []) {
      if (item.kind && inModule(item, mod)) out.push(item);
    }
  }
  return out;
}

// ---------------------------------------------------------------------------
// Rust: что видно на проводе
// ---------------------------------------------------------------------------

const STRING_TYPES = new Set(['String', 'str', 'PathBuf', 'Path', 'OsString', 'char', 'Uuid']);
const NUMBER_TYPES = new Set([
  'u8', 'u16', 'u32', 'u64', 'u128', 'usize', 'i8', 'i16', 'i32', 'i64', 'i128', 'isize', 'f32', 'f64',
  'NonZeroU32', 'NonZeroUsize',
]);
const LIST_TYPES = new Set(['Vec', 'VecDeque', 'HashSet', 'BTreeSet', 'IndexSet', 'BinaryHeap']);
const MAP_TYPES = new Set(['HashMap', 'BTreeMap', 'IndexMap', 'Map']);
const WRAPPERS = new Set(['Box', 'Arc', 'Rc', 'Cow', 'RefCell', 'Mutex']);

function blankDesc() {
  return {
    kinds: new Set(),
    nullable: false,
    absent: false,
    any: false,
    literals: new Set(),
    openString: false,
    excluded: new Set(),
    list: [],
    tuples: [],
    objects: [],
    // Псевдонимы TS, через которые прошло описание, — в том числе внутри
    // объединения (`'auto' | OcrEngineId`).
    aliasNames: new Set(),
  };
}

function mergeDesc(a, b) {
  for (const k of b.kinds) a.kinds.add(k);
  for (const l of b.literals) a.literals.add(l);
  for (const l of b.excluded) a.excluded.add(l);
  for (const n of b.aliasNames ?? []) a.aliasNames.add(n);
  a.nullable ||= b.nullable;
  a.absent ||= b.absent;
  a.any ||= b.any;
  a.openString ||= b.openString;
  a.list.push(...b.list);
  a.tuples.push(...b.tuples);
  a.objects.push(...b.objects);
  return a;
}

function isOption(ty) {
  return ty.kind === 'path' && ty.name === 'Option';
}

/**
 * Род типа Rust на проводе: строка, число, массив, объект — плюс значения
 * перечисления, если они известны, и ссылки на объявления для сверки вглубь.
 */
function rustDesc(ty, from, seen = new Set()) {
  const d = blankDesc();
  if (ty.kind === 'unit') {
    d.nullable = true;
    return d;
  }
  if (ty.kind === 'tuple') {
    d.kinds.add('array');
    d.tuples.push(ty.elems.map((e) => ({ rust: e, from })));
    return d;
  }
  if (ty.kind === 'array') {
    d.kinds.add('array');
    d.list.push({ rust: ty.elem, from });
    return d;
  }
  if (ty.kind !== 'path') {
    d.any = true;
    return d;
  }
  const { name, args } = ty;
  if (name === 'Option') return mergeDesc(rustDesc(args[0] ?? { kind: 'unknown' }, from, seen), { ...blankDesc(), nullable: true });
  if (STRING_TYPES.has(name) || (name === 'Cow' && args[0]?.name === 'str')) {
    d.kinds.add('string');
    d.openString = true;
    return d;
  }
  if (NUMBER_TYPES.has(name)) {
    d.kinds.add('number');
    return d;
  }
  if (name === 'bool') {
    d.kinds.add('boolean');
    return d;
  }
  if (LIST_TYPES.has(name)) {
    d.kinds.add('array');
    d.list.push({ rust: args[0] ?? { kind: 'unknown' }, from });
    return d;
  }
  if (MAP_TYPES.has(name)) {
    d.kinds.add('object');
    return d;
  }
  if (WRAPPERS.has(name) && args[0]) return rustDesc(args[0], from, seen);
  if (name === 'Value' || name === 'Json') {
    d.any = true;
    return d;
  }
  const item = resolveRust(ty, from);
  if (!item || item.ambiguous || seen.has(item)) {
    d.any = true;
    return d;
  }
  if (!item.kind) {
    // Псевдоним `type X = …`.
    return rustDesc(item.type, item.file, new Set([...seen, item]));
  }
  return itemDesc(item, seen);
}

function itemDesc(item, seen = new Set()) {
  const d = blankDesc();
  const metas = item.serde;
  if (item.kind === 'struct') {
    if (hasMeta(metas, 'transparent') || (item.shape === 'tuple' && item.tuple.length === 1)) {
      return rustDesc(item.tuple[0] ?? item.fields[0]?.type ?? { kind: 'unknown' }, item.file, new Set([...seen, item]));
    }
    if (item.shape === 'unit') {
      d.nullable = true;
      return d;
    }
    if (item.shape === 'tuple') {
      d.kinds.add('array');
      d.tuples.push(item.tuple.map((e) => ({ rust: e, from: item.file })));
      return d;
    }
    d.kinds.add('object');
    d.objects.push({ rustItem: item });
    return d;
  }
  // Перечисление.
  if (hasMeta(metas, 'untagged')) {
    d.any = true;
    return d;
  }
  const rule = metaValue(metas, 'rename_all');
  const tag = metaValue(metas, 'tag');
  const allUnit = item.variants.every((v) => v.shape === 'unit');
  if (allUnit && !tag) {
    d.kinds.add('string');
    for (const v of item.variants) {
      if (hasMeta(v.serde, 'skip')) continue;
      d.literals.add(metaValue(v.serde, 'rename') ?? renameVariant(v.name, rule));
    }
    return d;
  }
  if (tag) {
    d.kinds.add('object');
    d.objects.push({ rustItem: item });
    return d;
  }
  // Внешняя метка: единичные варианты — строкой, остальные — `{ "Вариант": … }`.
  if (item.variants.some((v) => v.shape === 'unit')) d.kinds.add('string');
  d.kinds.add('object');
  d.objects.push({ rustItem: item });
  return d;
}

/**
 * Поля структуры так, как их видит провод: с `rename_all`, `rename`,
 * `flatten`, `skip` и признаком «можно не присылать».
 */
function wireFields(item, fields, rule, containerDefault, out = new Map(), viaOptionalFlatten = false) {
  for (const f of fields) {
    const metas = f.serde;
    if (hasMeta(metas, 'flatten')) {
      const inner = isOption(f.type) ? f.type.args[0] : f.type;
      const target = resolveRust(inner, item.file);
      if (target && !target.ambiguous && target.kind === 'struct') {
        wireFields(
          target,
          target.fields,
          metaValue(target.serde, 'rename_all'),
          hasMeta(target.serde, 'default'),
          out,
          viaOptionalFlatten || isOption(f.type) || hasMeta(metas, 'default'),
        );
      }
      continue;
    }
    const wire = metaValue(metas, 'rename') ?? renameField(f.name, rule);
    const skipAll = hasMeta(metas, 'skip');
    out.set(wire, {
      wire,
      rustName: f.name,
      line: f.line,
      file: item.file,
      owner: item,
      type: f.type,
      aliases: metas.filter((m) => m.key === 'alias').map((m) => m.value),
      optionalDe:
        isOption(f.type) || hasMeta(metas, 'default') || containerDefault || viaOptionalFlatten,
      requiredDe: !(isOption(f.type) || hasMeta(metas, 'default') || containerDefault || viaOptionalFlatten),
      maySkipSer: hasMeta(metas, 'skip_serializing_if'),
      noSer: skipAll || hasMeta(metas, 'skip_serializing'),
      noDe: skipAll || hasMeta(metas, 'skip_deserializing'),
    });
  }
  return out;
}

function structWire(item) {
  return wireFields(item, item.fields, metaValue(item.serde, 'rename_all'), hasMeta(item.serde, 'default'));
}

// ---------------------------------------------------------------------------
// TypeScript
// ---------------------------------------------------------------------------

function loadTs(file) {
  return ts.createSourceFile(file, readFileSync(file, 'utf8'), ts.ScriptTarget.Latest, true, ts.ScriptKind.TS);
}

const typesSf = loadTs(TYPES_TS);
const clientSf = loadTs(CLIENT_TS);

function lineOf(node) {
  const sf = node.getSourceFile();
  return `${rel(sf.fileName)}:${sf.getLineAndCharacterOfPosition(node.getStart()).line + 1}`;
}

/** Объявления `types.ts`: интерфейсы и псевдонимы. */
const tsDecls = new Map();
for (const st of typesSf.statements) {
  if (ts.isInterfaceDeclaration(st)) {
    tsDecls.set(st.name.text, { kind: 'interface', name: st.name.text, node: st });
  } else if (ts.isTypeAliasDeclaration(st)) {
    tsDecls.set(st.name.text, { kind: 'alias', name: st.name.text, node: st });
  }
}

function propName(name) {
  if (ts.isIdentifier(name) || ts.isStringLiteral(name) || ts.isNumericLiteral(name)) return name.text;
  return name.getText();
}

/** Поля интерфейса вместе с унаследованными через `extends`. */
function tsMembers(decl, out = new Map()) {
  for (const clause of decl.node.heritageClauses ?? []) {
    for (const t of clause.types) {
      const base = tsDecls.get(t.expression.getText());
      if (base && base.kind === 'interface') tsMembers(base, out);
    }
  }
  for (const m of decl.node.members) {
    if (!ts.isPropertySignature(m) || !m.name) continue;
    out.set(propName(m.name), { name: propName(m.name), optional: !!m.questionToken, type: m.type, node: m });
  }
  return out;
}

function literalMembers(typeLiteral) {
  const out = new Map();
  for (const m of typeLiteral.members) {
    if (!ts.isPropertySignature(m) || !m.name) continue;
    out.set(propName(m.name), { name: propName(m.name), optional: !!m.questionToken, type: m.type, node: m });
  }
  return out;
}

/** Род типа TS — в тех же терминах, что `rustDesc`. */
function tsDesc(node, seen = new Set()) {
  const d = blankDesc();
  if (!node) {
    d.any = true;
    return d;
  }
  switch (node.kind) {
    case ts.SyntaxKind.StringKeyword:
      d.kinds.add('string');
      d.openString = true;
      return d;
    case ts.SyntaxKind.NumberKeyword:
    case ts.SyntaxKind.BigIntKeyword:
      d.kinds.add('number');
      return d;
    case ts.SyntaxKind.BooleanKeyword:
      d.kinds.add('boolean');
      return d;
    case ts.SyntaxKind.NullKeyword:
      d.nullable = true;
      return d;
    case ts.SyntaxKind.UndefinedKeyword:
      d.absent = true;
      return d;
    case ts.SyntaxKind.VoidKeyword:
      d.nullable = true;
      d.absent = true;
      return d;
    case ts.SyntaxKind.UnknownKeyword:
    case ts.SyntaxKind.AnyKeyword:
    case ts.SyntaxKind.ObjectKeyword:
      d.any = true;
      return d;
  }
  if (ts.isParenthesizedTypeNode(node)) return tsDesc(node.type, seen);
  if (ts.isLiteralTypeNode(node)) {
    const lit = node.literal;
    if (lit.kind === ts.SyntaxKind.NullKeyword) d.nullable = true;
    else if (ts.isStringLiteral(lit)) {
      d.kinds.add('string');
      d.literals.add(lit.text);
    } else if (lit.kind === ts.SyntaxKind.TrueKeyword || lit.kind === ts.SyntaxKind.FalseKeyword) d.kinds.add('boolean');
    else d.kinds.add('number');
    return d;
  }
  if (ts.isUnionTypeNode(node)) {
    for (const t of node.types) mergeDesc(d, tsDesc(t, seen));
    return d;
  }
  if (ts.isArrayTypeNode(node)) {
    d.kinds.add('array');
    d.list.push({ ts: node.elementType });
    return d;
  }
  if (ts.isTupleTypeNode(node)) {
    d.kinds.add('array');
    d.tuples.push(node.elements.map((e) => ({ ts: ts.isNamedTupleMember(e) ? e.type : e })));
    return d;
  }
  if (ts.isTypeLiteralNode(node)) {
    if (node.members.some((m) => ts.isIndexSignatureDeclaration(m))) {
      d.kinds.add('object');
      return d;
    }
    d.kinds.add('object');
    d.objects.push({ inline: literalMembers(node), node });
    return d;
  }
  if (ts.isTypeReferenceNode(node)) {
    const name = node.typeName.getText();
    const args = node.typeArguments ?? [];
    if (name === 'Array' || name === 'ReadonlyArray') {
      d.kinds.add('array');
      d.list.push({ ts: args[0] });
      return d;
    }
    if (name === 'Record' || name === 'Map') {
      d.kinds.add('object');
      return d;
    }
    if (name === 'Exclude' && args.length === 2) {
      // `Exclude<OfficeEngineId, 'auto'>` — сознательное подмножество: что
      // вычтено явно, то и не требуется.
      const base = tsDesc(args[0], seen);
      const cut = tsDesc(args[1], seen);
      for (const l of cut.literals) {
        base.literals.delete(l);
        base.excluded.add(l);
      }
      return base;
    }
    const decl = tsDecls.get(name);
    if (!decl || seen.has(name)) {
      d.any = true;
      return d;
    }
    if (decl.kind === 'interface') {
      d.kinds.add('object');
      d.objects.push({ tsName: name });
      return d;
    }
    const inner = tsDesc(decl.node.type, new Set([...seen, name]));
    // Объединение объектов под одним именем сверяется как целое — с
    // перечислением ядра, а не по членам.
    if (inner.objects.length) {
      inner.objects = [{ tsName: name, alias: true }];
    }
    inner.aliasNames.add(name);
    return inner;
  }
  d.any = true;
  return d;
}

// ---------------------------------------------------------------------------
// Сверка
// ---------------------------------------------------------------------------

/** Пары «объявление TS ↔ объявление ядра» с направлениями: `de` — в ядро, `ser` — из ядра. */
const pairs = new Map();
/** Псевдонимы-перечисления TS, которые встретились против ядра хоть где-то. */
const coveredAliases = new Set();

function pairKey(tsName, item) {
  return `${tsName}\u0000${itemPath(item)}`;
}

function directionsOf(item) {
  const dirs = new Set();
  if (item.de) dirs.add('de');
  if (item.ser) dirs.add('ser');
  return dirs;
}

function addPair(tsName, item, dirs, via) {
  const key = pairKey(tsName, item);
  let pair = pairs.get(key);
  if (!pair) {
    pair = { tsName, item, dirs: new Set(), via };
    pairs.set(key, pair);
  }
  const before = pair.dirs.size;
  // Направление — пересечение того, как тип используется, и того, что ядро
  // для него выводит: структура только с `Deserialize` из ядра не придёт.
  for (const d of dirs) if (directionsOf(item).has(d)) pair.dirs.add(d);
  return pair.dirs.size !== before || !pair.walked;
}

function describeDesc(d) {
  if (d.any) return 'любой';
  const parts = [];
  if (d.literals.size && !d.openString) parts.push([...d.literals].map((l) => `'${l}'`).join(' | '));
  else if (d.kinds.has('string')) parts.push('строка');
  if (d.kinds.has('number')) parts.push('число');
  if (d.kinds.has('boolean')) parts.push('логическое');
  if (d.kinds.has('array')) parts.push('массив');
  if (d.kinds.has('object')) parts.push('объект');
  if (d.nullable) parts.push('null');
  return parts.join(' | ') || 'пусто';
}

/**
 * Сравнивает тип TS с типом ядра: род, значения перечисления, `null`, а
 * вглубь — элементы массивов и пары объявлений. В режиме `discover` только
 * собирает пары, ничего не сообщая: сначала надо узнать все направления, в
 * которых тип ходит, и лишь потом судить.
 */
function relate(tsSide, rustSide, dirs, at, subject, discover) {
  const T = tsSide.desc ?? tsDesc(tsSide.ts);
  const R = rustSide.desc ?? rustDesc(rustSide.rust, rustSide.from);
  // Псевдоним, до которого дотянулся граф, сверен там, где он ходит, — даже
  // если ядро принимает его простой строкой. Сопоставлять его по имени после
  // этого нельзя: `OfficeEngineId` в ядре — перечисление с `kebab-case`
  // (`libre-office`), а по проводу движок идёт строкой и разбирается
  // `OfficeEngineId::parse`, который знает только `libreoffice`.
  for (const name of T.aliasNames) coveredAliases.add(name);
  if (T.any || R.any) return;

  if (!discover) {
    const tk = [...T.kinds].sort().join(',');
    const rk = [...R.kinds].sort().join(',');
    if (tk !== rk && T.kinds.size && R.kinds.size) {
      report(errors, at, subject, `род типа расходится: в TS ${describeDesc(T)}, в ядре ${describeDesc(R)}`);
      return;
    }
    if (!T.kinds.size && R.kinds.size && !T.nullable) {
      report(errors, at, subject, `в TS пусто, а ядро отдаёт ${describeDesc(R)}`);
    }
    // Значения перечислений.
    if (T.kinds.has('string') && R.kinds.has('string') && !T.openString && !R.openString && R.literals.size) {
      const ghost = [...T.literals].filter((l) => !R.literals.has(l));
      const missing = [...R.literals].filter((l) => !T.literals.has(l) && !T.excluded.has(l));
      if (ghost.length) {
        report(errors, at, subject, `значения есть в TS, но нет в ядре: ${ghost.map((l) => `'${l}'`).join(', ')}`);
      }
      if (missing.length) {
        const text = `значения есть в ядре, но нет в TS: ${missing.map((l) => `'${l}'`).join(', ')}`;
        if (dirs.has('ser')) report(errors, at, subject, text);
        else report(warnings, at, subject, `${text} — интерфейс их не пришлёт, но зеркало неполное`);
      }
    }
    // `null`.
    if (dirs.has('ser') && R.nullable && !T.nullable && T.kinds.size) {
      report(
        warnings,
        at,
        subject,
        T.absent
          ? 'ядро присылает null, а TS ждёт отсутствие поля (`?` без `| null`)'
          : 'ядро может прислать null, а в TS его нет',
      );
    }
    if (dirs.has('de') && T.nullable && !R.nullable && R.kinds.size) {
      report(warnings, at, subject, 'TS разрешает null, а ядро его не примет: поле в Rust не `Option`');
    }
  }

  // Вглубь.
  if (T.list.length === 1 && R.list.length === 1) {
    relate(T.list[0], R.list[0], dirs, at, `${subject}[]`, discover);
  }
  if (T.tuples.length === 1 && R.tuples.length === 1) {
    const [tt, rt] = [T.tuples[0], R.tuples[0]];
    if (tt.length === rt.length) tt.forEach((e, k) => relate(e, rt[k], dirs, at, `${subject}[${k}]`, discover));
    else if (!discover) report(errors, at, subject, `кортеж из ${tt.length} в TS против ${rt.length} в ядре`);
  } else if (T.tuples.length === 1 && R.list.length === 1) {
    // `[number, number]` против `[f32; 2]`.
    T.tuples[0].forEach((e, k) => relate(e, R.list[0], dirs, at, `${subject}[${k}]`, discover));
  }
  if (T.objects.length === 1 && R.objects.length === 1) {
    const to = T.objects[0];
    const ro = R.objects[0].rustItem;
    if (to.tsName) {
      addPair(to.tsName, ro, dirs, `${subject}`);
    } else if (to.inline) {
      compareMembers(to.inline, ro, dirs, at, subject, discover, structWire(ro));
    }
  }
}

/** Ближайшие по написанию имена — подсказка к призраку. */
function lookalikes(name, candidates) {
  const low = name.toLowerCase();
  return candidates.filter((c) => {
    const cl = c.toLowerCase();
    return cl.startsWith(low) || low.startsWith(cl) || cl.includes(low) || low.includes(cl) || editDistance(cl, low) <= 2;
  });
}

function editDistance(a, b) {
  const dp = Array.from({ length: a.length + 1 }, (_, i) => [i, ...Array(b.length).fill(0)]);
  for (let j = 1; j <= b.length; j++) dp[0][j] = j;
  for (let i = 1; i <= a.length; i++)
    for (let j = 1; j <= b.length; j++)
      dp[i][j] = Math.min(dp[i - 1][j] + 1, dp[i][j - 1] + 1, dp[i - 1][j - 1] + (a[i - 1] === b[j - 1] ? 0 : 1));
  return dp[a.length][b.length];
}

/**
 * Поля TS против полей ядра. `rustWire` — то, что ядро видит на проводе;
 * `tagName` — метка внутренне помеченного перечисления, она общая и
 * сверяется отдельно.
 */
function compareMembers(members, item, dirs, at, subject, discover, rustWire, tagName) {
  const rustLeft = new Set([...rustWire.keys()].filter((w) => {
    const f = rustWire.get(w);
    // Поле, которое не ходит ни в одну из нужных сторон, сверять не с чем.
    return !((dirs.has('ser') ? f.noSer : true) && (dirs.has('de') ? f.noDe : true));
  }));
  for (const m of members.values()) {
    if (m.name === tagName) continue;
    let f = rustWire.get(m.name);
    if (!f) f = [...rustWire.values()].find((x) => x.aliases.includes(m.name));
    const where = m.node ? lineOf(m.node) : at;
    const full = `${subject}.${m.name}`;
    if (!f || (dirs.has('ser') && !dirs.has('de') && f.noSer) || (dirs.has('de') && !dirs.has('ser') && f.noDe)) {
      if (!discover) {
        const unpaired = [...rustLeft].filter((w) => !members.has(w));
        const similar = lookalikes(m.name, unpaired);
        const hint = similar.length ? `; в ядре без пары: ${similar.join(', ')}` : '';
        const fate = dirs.has('de') ? 'serde его молча выбросит' : 'ядро его не присылает';
        report(errors, where, full, `поле есть в TS, но нет в ядре (${itemAt(item)} ${item.name}) — ${fate}${hint}`);
      }
      continue;
    }
    rustLeft.delete(f.wire);
    if (!discover) {
      if (dirs.has('de') && m.optional && f.requiredDe) {
        report(warnings, where, full, `в TS необязательное, а ядро требует его всегда (${rel(f.file)}:${f.line})`);
      }
      if (dirs.has('ser') && !m.optional && f.maySkipSer) {
        report(warnings, where, full, `в TS обязательное, а ядро его опускает (skip_serializing_if, ${rel(f.file)}:${f.line})`);
      }
    }
    relate({ ts: m.type }, { rust: f.type, from: f.file }, dirs, where, full, discover);
  }
  if (!discover) {
    for (const w of rustLeft) {
      if (w === tagName) continue;
      const f = rustWire.get(w);
      const text = dirs.has('de') && !dirs.has('ser') && f.requiredDe
        ? `поле есть в ядре и обязательно, но нет в TS — вызов упадёт на разборе (${rel(f.file)}:${f.line})`
        : `поле есть в ядре, но нет в TS (${rel(f.file)}:${f.line} ${f.rustName})`;
      report(errors, at, `${subject}.${w}`, text);
    }
  }
}

/** Псевдоним-объединение TS против перечисления ядра с меткой. */
function compareTaggedEnum(decl, item, dirs, discover) {
  const at = lineOf(decl.node);
  const tag = metaValue(item.serde, 'tag');
  const content = metaValue(item.serde, 'content');
  const rule = metaValue(item.serde, 'rename_all');
  const fieldsRule = metaValue(item.serde, 'rename_all_fields');
  const variants = new Map();
  for (const v of item.variants) {
    if (hasMeta(v.serde, 'skip')) continue;
    variants.set(metaValue(v.serde, 'rename') ?? renameVariant(v.name, rule), v);
  }
  const members = ts.isUnionTypeNode(decl.node.type) ? decl.node.type.types : [decl.node.type];
  const seen = new Set();
  if (!tag || content) {
    if (!discover) report(warnings, at, decl.name, `перечисление ядра ${item.name} помечено не внутренней меткой — сверяются только имена вариантов`);
  }
  for (const member of members) {
    if (!ts.isTypeLiteralNode(member)) continue;
    const props = literalMembers(member);
    const tagProp = props.get(tag);
    const tagDesc = tagProp ? tsDesc(tagProp.type) : null;
    const name = tagDesc && tagDesc.literals.size === 1 ? [...tagDesc.literals][0] : null;
    const where = lineOf(member);
    if (!name) {
      if (!discover) report(errors, where, decl.name, `у члена объединения нет метки '${tag}' с одним значением`);
      continue;
    }
    const v = variants.get(name);
    if (!v) {
      if (!discover) report(errors, where, `${decl.name}['${name}']`, `варианта нет в ядре (${itemAt(item)} ${item.name})`);
      continue;
    }
    seen.add(name);
    // Поля вариантов `rename_all` контейнера НЕ касается — только
    // `rename_all_fields` и собственный `rename_all` варианта. Отсюда
    // `snake_case` в теле варианта при `camelCase` у самого перечисления.
    let wire = new Map();
    if (v.shape === 'named') {
      wire = wireFields(item, v.fields, metaValue(v.serde, 'rename_all') ?? fieldsRule, false);
    } else if (v.shape === 'tuple' && v.tuple.length === 1) {
      const inner = resolveRust(v.tuple[0], item.file);
      if (inner && !inner.ambiguous && inner.kind === 'struct') wire = structWire(inner);
    }
    compareMembers(props, item, dirs, where, `${decl.name}['${name}']`, discover, wire, tag);
  }
  if (!discover) {
    const missing = [...variants.keys()].filter((k) => !seen.has(k));
    if (missing.length) {
      const text = `варианты есть в ядре, но нет в TS: ${missing.map((l) => `'${l}'`).join(', ')} (${itemAt(item)})`;
      if (dirs.has('ser')) report(errors, at, decl.name, text);
      else report(warnings, at, decl.name, `${text} — интерфейс их не пришлёт, но зеркало неполное`);
    }
  }
}

function comparePair(pair, discover) {
  const decl = tsDecls.get(pair.tsName);
  const { item, dirs } = pair;
  if (!decl || !dirs.size) return;
  const at = lineOf(decl.node);
  if (decl.kind === 'interface') {
    if (item.kind !== 'struct' || item.shape !== 'named') {
      if (!discover) report(errors, at, pair.tsName, `интерфейс против ${item.kind === 'enum' ? 'перечисления' : 'структуры без полей'} ${item.name} (${itemAt(item)})`);
      return;
    }
    compareMembers(tsMembers(decl), item, dirs, at, pair.tsName, discover, structWire(item));
    return;
  }
  // Псевдоним.
  if (item.kind === 'enum' && !item.variants.every((v) => v.shape === 'unit')) {
    compareTaggedEnum(decl, item, dirs, discover);
    return;
  }
  relate({ ts: decl.node.type }, { desc: itemDesc(item) }, dirs, at, pair.tsName, discover);
}

// ---------------------------------------------------------------------------
// Команды
// ---------------------------------------------------------------------------

/** Типы, которые Tauri подставляет сам: из интерфейса они не приходят. */
const INJECTED = new Set(['State', 'AppHandle', 'Window', 'Webview', 'WebviewWindow', 'Request']);

const rustCommands = new Map();
for (const p of rustParsed) {
  if (p.file !== COMMANDS_RS) continue;
  for (const c of p.commands) rustCommands.set(c.name, c);
}

/** Имена из `generate_handler![…]`: команда без регистрации отвечает «не найдена». */
function registeredCommands() {
  const toks = rustByFile.get(LIB_RS)?.toks ?? [];
  const out = new Set();
  for (let i = 0; i < toks.length; i++) {
    if (toks[i].v !== 'generate_handler' || toks[i + 1]?.v !== '!') continue;
    const end = matchClose(toks, i + 2);
    for (const part of splitTop(toks.slice(i + 3, end), ',')) {
      const idents = part.filter((x) => x.t === 'ident');
      if (idents.length) out.add(idents[idents.length - 1].v);
    }
  }
  return out;
}

/** Возвращаемый тип команды без обёртки `AppResult`/`Result`. */
function unwrapResult(ty) {
  if (ty.kind === 'path' && (ty.name === 'AppResult' || ty.name === 'Result') && ty.args[0]) return ty.args[0];
  return ty;
}

/** Параметр стрелочной функции, внутри которой стоит вызов. */
function enclosingParam(node, name) {
  for (let p = node.parent; p; p = p.parent) {
    if (ts.isArrowFunction(p) || ts.isFunctionDeclaration(p) || ts.isFunctionExpression(p) || ts.isMethodDeclaration(p)) {
      const param = p.parameters.find((x) => ts.isIdentifier(x.name) && x.name.text === name);
      if (param) return param;
    }
  }
  return null;
}

/** Что на самом деле уходит под ключом объекта аргументов. */
function argSide(init, call) {
  if (ts.isIdentifier(init)) {
    const param = enclosingParam(call, init.text);
    if (!param) return { desc: { ...blankDesc(), any: true }, optional: false };
    let desc;
    if (param.type) desc = tsDesc(param.type);
    else {
      desc = blankDesc();
      if (param.initializer && ts.isStringLiteral(param.initializer)) {
        desc.kinds.add('string');
        desc.openString = true;
      } else desc.any = true;
    }
    // Параметр со значением по умолчанию (`extension = 'pdf'`) уходит всегда.
    return { desc, optional: !!param.questionToken && !param.initializer, node: param };
  }
  if (ts.isObjectLiteralExpression(init)) {
    const members = new Map();
    for (const prop of init.properties) {
      const key = prop.name ? propName(prop.name) : null;
      if (!key) continue;
      const value = ts.isShorthandPropertyAssignment(prop) ? prop.name : prop.initializer;
      const side = argSide(value, call);
      members.set(key, { name: key, optional: side.optional, side, node: prop });
    }
    const desc = blankDesc();
    desc.kinds.add('object');
    desc.objects.push({ inlineArgs: members });
    return { desc, optional: false, inlineArgs: members };
  }
  if (ts.isStringLiteral(init) || ts.isNoSubstitutionTemplateLiteral(init)) {
    const desc = blankDesc();
    desc.kinds.add('string');
    desc.literals.add(init.text);
    return { desc, optional: false };
  }
  return { desc: { ...blankDesc(), any: true }, optional: false };
}

/** Вызовы `call('команда', {…})` и `invoke('команда', {…})` в клиенте. */
function clientCalls() {
  const out = [];
  const visit = (node) => {
    if (ts.isCallExpression(node)) {
      const callee = node.expression;
      const name = ts.isIdentifier(callee) ? callee.text : ts.isPropertyAccessExpression(callee) ? callee.name.text : null;
      const first = node.arguments[0];
      if ((name === 'call' || name === 'invoke') && first && ts.isStringLiteral(first)) {
        out.push({
          command: first.text,
          node,
          args: node.arguments[1] ? argSide(node.arguments[1], node) : null,
          ret: node.typeArguments?.[0] ?? null,
        });
      }
    }
    ts.forEachChild(node, visit);
  };
  visit(clientSf);
  return out;
}

/** Подписки `subscribe<T>('событие', …)`. */
function clientEvents() {
  const out = [];
  const visit = (node) => {
    if (ts.isCallExpression(node) && ts.isIdentifier(node.expression) && (node.expression.text === 'subscribe' || node.expression.text === 'listen')) {
      const first = node.arguments[0];
      if (first && ts.isStringLiteral(first)) out.push({ event: first.text, node, payload: node.typeArguments?.[0] ?? null });
    }
    ts.forEachChild(node, visit);
  };
  visit(clientSf);
  return out;
}

/**
 * Аргументы вызова против параметров команды. Лишний ключ Tauri молча
 * пропускает — это тот же призрак, что и лишнее поле.
 */
function relateCall(call, cmd, discover) {
  const at = lineOf(call.node);
  const subject = `invoke('${call.command}')`;
  const params = cmd.params.filter((p) => !(p.type.kind === 'path' && INJECTED.has(p.type.name)));
  const wireName = (n) => (cmd.renameAll === 'snake_case' ? n : renameField(n, 'camelCase'));
  const byWire = new Map(params.map((p) => [wireName(p.name), p]));
  const given = call.args?.inlineArgs ?? new Map();
  if (call.args && !call.args.inlineArgs && !discover) {
    report(warnings, at, subject, 'аргументы переданы не литералом объекта — сверить нечего');
  }
  for (const [key, m] of given) {
    const p = byWire.get(key);
    const where = lineOf(m.node);
    if (!p) {
      if (!discover) {
        const similar = lookalikes(key, [...byWire.keys()].filter((k) => !given.has(k)));
        report(errors, where, `${subject}.${key}`, `аргумента нет у команды (${rel(cmd.file)}:${cmd.line}) — Tauri его молча выбросит${similar.length ? `; без пары: ${similar.join(', ')}` : ''}`);
      }
      continue;
    }
    if (!discover && m.optional && !isOption(p.type)) {
      report(warnings, where, `${subject}.${key}`, `в TS необязательный, а команда требует его всегда (${rel(cmd.file)}:${cmd.line})`);
    }
    relate(m.side, { rust: p.type, from: cmd.file }, new Set(['de']), where, `${subject}.${key}`, discover);
  }
  if (!discover) {
    for (const [key, p] of byWire) {
      if (given.has(key) || isOption(p.type)) continue;
      report(errors, at, `${subject}.${key}`, `команда требует аргумент, а клиент его не передаёт (${rel(cmd.file)}:${cmd.line})`);
    }
  }
  if (call.ret) {
    relate({ ts: call.ret }, { rust: unwrapResult(cmd.ret), from: cmd.file }, new Set(['ser']), at, `${subject} → ответ`, discover);
  }
}

/**
 * Места `emit("событие", Тип { … })`: тип полезной нагрузки, когда она
 * собрана литералом структуры. Переменную (`&progress`) так не разобрать —
 * такие события сопоставляются по имени.
 */
function rustEmits() {
  const out = [];
  for (const p of rustParsed) {
    const toks = p.toks;
    for (let i = 0; i < toks.length; i++) {
      if (!(toks[i].v === 'emit' || toks[i].v === 'emit_to') || toks[i + 1]?.v !== '(') continue;
      let k = i + 2;
      if (toks[i].v === 'emit_to') {
        while (k < toks.length && toks[k].v !== ',') k++;
        k++;
      }
      if (toks[k]?.t !== 'str' || toks[k + 1]?.v !== ',') continue;
      const event = toks[k].v;
      let s = k + 2;
      if (toks[s]?.v === '&') s++;
      const segs = [];
      while (toks[s]?.t === 'ident') {
        segs.push(toks[s].v);
        if (toks[s + 1]?.v !== '::') break;
        s += 2;
      }
      if (!segs.length || toks[s + 1]?.v !== '{') continue;
      const item = resolveRust({ kind: 'path', segs, name: segs[segs.length - 1], args: [] }, p.file);
      if (item && !item.ambiguous && item.kind) out.push({ event, item, at: `${rel(p.file)}:${toks[i].line}` });
    }
  }
  return out;
}

/** Коды ошибок: `AppError::code` против `CoreError['code']`. */
function checkErrorCodes() {
  const toks = rustByFile.get(ERROR_RS)?.toks ?? [];
  const codes = new Set();
  for (let i = 0; i < toks.length; i++) {
    if (toks[i].v === 'fn' && toks[i + 1]?.v === 'code') {
      let k = i;
      while (toks[k].v !== '{') k++;
      const end = matchClose(toks, k);
      for (let j = k; j < end; j++) if (toks[j].v === '=>' && toks[j + 1]?.t === 'str') codes.add(toks[j + 1].v);
    }
  }
  const decl = tsDecls.get('CoreError');
  const code = decl && tsMembers(decl).get('code');
  if (!code || !codes.size) {
    report(errors, rel(ERROR_RS), 'CoreError.code', 'не нашёл коды ошибок — сторож устарел');
    return;
  }
  const d = tsDesc(code.type);
  const ghost = [...d.literals].filter((c) => !codes.has(c));
  const missing = [...codes].filter((c) => !d.literals.has(c));
  if (ghost.length) report(errors, lineOf(code.node), 'CoreError.code', `кодов нет в AppError::code: ${ghost.join(', ')}`);
  if (missing.length) report(errors, lineOf(code.node), 'CoreError.code', `коды есть в ядре, но нет в TS: ${missing.join(', ')}`);
}

// ---------------------------------------------------------------------------
// Прогон
// ---------------------------------------------------------------------------

const registered = registeredCommands();
const calls = clientCalls();
const invoked = new Set(calls.map((c) => c.command));

for (const c of calls) {
  const cmd = rustCommands.get(c.command);
  if (!cmd) {
    report(errors, lineOf(c.node), `invoke('${c.command}')`, 'такой команды нет в commands.rs');
    continue;
  }
  if (!registered.has(c.command)) {
    report(errors, lineOf(c.node), `invoke('${c.command}')`, `команда не зарегистрирована в generate_handler! (${rel(LIB_RS)})`);
  }
}
for (const [name, cmd] of rustCommands) {
  if (!registered.has(name)) {
    report(errors, `${rel(cmd.file)}:${cmd.line}`, name, 'команда не зарегистрирована в generate_handler!');
  }
  if (!invoked.has(name)) {
    report(warnings, `${rel(cmd.file)}:${cmd.line}`, name, 'интерфейс эту команду не вызывает');
  }
}
for (const name of registered) {
  if (!rustCommands.has(name)) report(errors, rel(LIB_RS), name, 'зарегистрирована, но в commands.rs нет такой команды');
}

// События: подписка на событие, которого ядро не шлёт, молчит вечно.
const rustStrings = new Set(rustParsed.flatMap((p) => [...p.strings]));
const events = clientEvents();
const emits = rustEmits();
for (const e of events) {
  if (!rustStrings.has(e.event)) report(errors, lineOf(e.node), `событие '${e.event}'`, 'ядро такого события не шлёт');
}

/** Граф: аргументы и ответы команд плюс полезная нагрузка событий. */
function relateGraph(discover) {
  for (const c of calls) {
    const cmd = rustCommands.get(c.command);
    if (cmd) relateCall(c, cmd, discover);
  }
  for (const e of events) {
    if (!e.payload) continue;
    for (const emit of emits) {
      if (emit.event !== e.event) continue;
      relate({ ts: e.payload }, { desc: itemDesc(emit.item) }, new Set(['ser']), lineOf(e.node), `событие '${e.event}'`, discover);
    }
  }
}

// Сбор пар: сначала граф, потом — по именам, для того, до чего он не
// дотянулся. Обход повторяется, пока появляются новые пары или направления.
function discoverAll() {
  relateGraph(true);
  let changed = true;
  while (changed) {
    changed = false;
    for (const pair of [...pairs.values()]) {
      if (pair.walked && pair.walkedDirs === pair.dirs.size) continue;
      pair.walked = true;
      pair.walkedDirs = pair.dirs.size;
      comparePair(pair, true);
      changed = true;
    }
  }
}

discoverAll();

// По именам: полезная нагрузка событий и типы, не попавшие в граф.
const pairedTs = () => new Set([...pairs.values()].filter((p) => p.dirs.size).map((p) => p.tsName));
{
  const already = pairedTs();
  for (const [name, decl] of tsDecls) {
    if (already.has(name) || coveredAliases.has(name) || TS_ONLY.has(name)) continue;
    const renamed = RENAMED.get(name);
    let item = null;
    if (renamed) item = findRustByPath(renamed.rust);
    else {
      const found = namesakes(name);
      if (found.length === 1) item = found[0];
      else if (found.length > 1) {
        report(errors, lineOf(decl.node), name, `в ядре несколько типов с этим именем (${found.map(itemPath).join(', ')}), а граф команд до него не дотянулся — укажите нужный в RENAMED`);
        continue;
      }
    }
    if (item) addPair(name, item, directionsOf(item), 'по имени');
  }
  discoverAll();
}

relateGraph(false);
for (const pair of pairs.values()) comparePair(pair, false);

// Переименования и типы без пары.
{
  const paired = pairedTs();
  for (const pair of pairs.values()) {
    if (!pair.dirs.size || pair.tsName === pair.item.name) continue;
    if (!RENAMED.has(pair.tsName) && prefixedName(pair.tsName, pair.item)) continue;
    const renamed = RENAMED.get(pair.tsName);
    const decl = tsDecls.get(pair.tsName);
    if (!renamed) {
      report(errors, lineOf(decl.node), pair.tsName, `в ядре это ${itemPath(pair.item)} (${itemAt(pair.item)}) — объявите переименование в RENAMED с причиной или сведите имена`);
    } else if (renamed.rust !== itemPath(pair.item)) {
      report(errors, lineOf(decl.node), pair.tsName, `в RENAMED указан ${renamed.rust}, а по графу команд это ${itemPath(pair.item)}`);
    }
  }
  for (const [name, entry] of RENAMED) {
    if (!tsDecls.has(name)) report(warnings, rel(fileURLToPath(import.meta.url)), name, 'запись RENAMED про тип, которого в types.ts нет');
    else if (!findRustByPath(entry.rust)) report(errors, rel(fileURLToPath(import.meta.url)), name, `в ядре нет ${entry.rust}`);
  }
  for (const [name, decl] of tsDecls) {
    if (paired.has(name) || coveredAliases.has(name)) {
      if (TS_ONLY.has(name)) report(warnings, lineOf(decl.node), name, 'в TS_ONLY, но пара в ядре нашлась — запись устарела');
      continue;
    }
    if (TS_ONLY.has(name)) continue;
    report(errors, lineOf(decl.node), name, 'нет пары в ядре: ни через команды, ни по имени — добавьте в RENAMED или TS_ONLY с причиной');
  }
}

checkErrorCodes();

// ---------------------------------------------------------------------------
// Вывод
// ---------------------------------------------------------------------------

function dedupe(list) {
  const seen = new Set();
  return list.filter((x) => {
    const key = `${x.at}\u0000${x.subject}\u0000${x.text}`;
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

// `--pairs` — какие пары сторож нашёл и откуда: чтобы проверить его самого.
if (process.argv.includes('--pairs')) {
  for (const p of [...pairs.values()].sort((a, b) => a.tsName.localeCompare(b.tsName))) {
    console.log(`пара  ${p.tsName} ↔ ${itemPath(p.item)}  [${[...p.dirs].join(', ') || '—'}]  ${p.via}`);
  }
}

const errs = dedupe(errors);
const warns = dedupe(warnings);
for (const w of warns) console.log(`предупреждение  ${w.at}  ${w.subject}: ${w.text}`);
for (const e of errs) console.log(`ошибка          ${e.at}  ${e.subject}: ${e.text}`);
const summary = `сверка типов: ${pairs.size} пар, ${calls.length} вызовов; ошибок ${errs.length}, предупреждений ${warns.length}`;
if (errs.length) {
  console.error(summary);
  process.exit(1);
}
console.log(summary);
