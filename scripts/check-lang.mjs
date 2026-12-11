#!/usr/bin/env node
/**
 * Сторож языка интерфейса.
 *
 * Проверяет две вещи, которые иначе всплывают только на ревью:
 *
 * 1. **Словари.** Ключи в русском и английском словарях совпадают, ключ не
 *    встречается дважды, ключ начинается с имени области. Ключ в русском
 *    словаре без пары в английском — это надпись, которую человек на
 *    английском языке увидит ключом.
 *
 * 2. **Остатки русского в коде.** Надпись, оставшаяся в компоненте строкой,
 *    на английском языке останется по-русски. Сторож ищет кириллицу в
 *    строковых литералах и в тексте JSX — комментарии не считаются:
 *    комментарии в проекте по-русски, и это правильно.
 *
 *    Места, где русский текст нужен по делу — суффикс имени файла, токен
 *    протокола из ядра, — помечаются на строке комментарием
 *    `// lang-allow: причина`. Список исключений в одном файле разъезжался
 *    бы с кодом, а причина на месте видна тому, кто правит строку.
 *
 * Запуск: `node scripts/check-lang.mjs`.
 */

import { readdirSync, readFileSync, statSync } from 'node:fs';
import ts from 'typescript';
import { join, relative, extname, sep } from 'node:path';

const ROOT = process.cwd();
const SRC = join(ROOT, 'src');
const AREAS = join(SRC, 'lang', 'areas');

/**
 * Что по-русски остаться должно.
 *
 * Каждое место — с причиной: иначе через полгода никто не поймёт, почему
 * сторож молчит.
 */
const ALLOW = [
  { file: 'app/fonts.ts', reason: 'регулярное выражение: в нём список букв' },
  { file: 'app/settings.tsx', reason: 'шаблон имени файла скана — это текст для файла, а не надпись' },
];

/**
 * Строки, которые по-русски остаться должны.
 *
 * Слова для поиска — не надпись: по ним ищут инструмент, и в русском
 * интерфейсе ищут по-русски. В английском интерфейсе по тем же словам ищут
 * по-английски, поэтому в списке есть и они.
 */
const ALLOW_LINES = [
  { pattern: /keywords:/, reason: 'слова для поиска' },
  { pattern: /используется вне/, reason: 'внутренняя ошибка разработчика — её видит тот, кто пишет код' },
];

/**
 * С каких префиксов начинаются ключи области.
 *
 * У общих слов префиксов несколько: язык, шрифт и имя файла нужны всему
 * приложению, а не только одной области.
 */
const PREFIXES = {
  common: ['common.', 'lang.', 'font.', 'file.', 'ui.'],
  app: ['app.'],
};

/** Словари — там русский текст и должен быть. */
const DICT_PREFIX = 'src/lang/areas/';

function walk(dir, out = []) {
  for (const entry of readdirSync(dir)) {
    const full = join(dir, entry);
    if (statSync(full).isDirectory()) walk(full, out);
    else if (['.ts', '.tsx'].includes(extname(full))) out.push(full);
  }
  return out;
}

/**
 * Убирает комментарии, оставляя строки на месте.
 *
 * Свой разбор, а не регулярное выражение: в строках встречаются и `//`
 * (адреса), и `/*` (тексты шаблонов), и регулярное выражение съело бы
 * куски кода.
 */
function stripComments(code) {
  let out = '';
  let i = 0;
  const n = code.length;
  while (i < n) {
    const ch = code[i];
    const next = code[i + 1];
    if (ch === '/' && next === '/') {
      while (i < n && code[i] !== '\n') i++;
      continue;
    }
    if (ch === '/' && next === '*') {
      i += 2;
      // Переводы строк внутри комментария сохраняются: иначе номера строк в
      // замечаниях сбились бы на длину комментария.
      while (i < n && !(code[i] === '*' && code[i + 1] === '/')) {
        if (code[i] === '\n') out += '\n';
        i++;
      }
      i += 2;
      out += ' ';
      continue;
    }
    if (ch === "'" || ch === '"' || ch === '`') {
      const quote = ch;
      out += ch;
      i++;
      while (i < n) {
        if (code[i] === '\\') {
          out += code[i] + (code[i + 1] ?? '');
          i += 2;
          continue;
        }
        out += code[i];
        if (code[i] === quote) {
          i++;
          break;
        }
        i++;
      }
      continue;
    }
    out += ch;
    i++;
  }
  return out;
}

const CYRILLIC = /[А-Яа-яЁё]/;

/**
 * Пометка на строке: «здесь русский текст нужен по делу».
 *
 * Пишется комментарием рядом с кодом, с причиной после двоеточия: без
 * причины через полгода никто не поймёт, почему сторож молчит.
 */
const ALLOW_MARK = /lang-allow:\s*(.*?)(?:\s*\*\/)?\s*$/;

/** Кириллица в строковых литералах и в тексте JSX. */
function leftovers(code) {
  const clean = stripComments(code);
  const hits = [];
  const lines = clean.split(/\r?\n/);
  // Исходные строки нужны для пометок: комментарий с пометкой сторож
  // вырезает вместе с остальными комментариями.
  const raw = code.split(/\r?\n/);
  // Слова для поиска идут многострочными массивами: пока такой массив открыт,
  // строки в нём — не надписи, а слова, по которым ищут инструмент.
  let inKeywords = false;
  lines.forEach((line, index) => {
    const mark = ALLOW_MARK.exec(raw[index] ?? '');
    if (mark) {
      // Пометка без причины — замечание сторожа: молчать без причины нельзя.
      if (!mark[1].trim()) hits.push({ line: index + 1, text: 'пометка lang-allow без причины' });
      return;
    }
    if (/keywords:\s*\[/.test(line)) inKeywords = true;
    else if (inKeywords && /\]/.test(line)) inKeywords = false;
    else if (inKeywords) return;
    if (!CYRILLIC.test(line)) return;
    // Регулярные выражения и живые строки в комментариях — их пропускаем.
    if (/\/[^\n]*\/[a-z]*\s*[;,)]/.test(line) && !/['"`]/.test(line)) return;
    if (ALLOW_LINES.some((rule) => rule.pattern.test(line))) return;
    hits.push({ line: index + 1, text: line.trim() });
  });
  return hits;
}

/**
 * Ключи и тексты из словаря области.
 *
 * Разбор через TypeScript: регулярное выражение путалось в кавычках внутри
 * значения и молча теряло записи — проверка паритета проходила, ничего не
 * проверяя.
 */
function unwrap(expr) {
  let node = expr;
  for (;;) {
    if (ts.isAsExpression(node) || ts.isSatisfiesExpression(node)) { node = node.expression; continue; }
    if (ts.isParenthesizedExpression(node)) { node = node.expression; continue; }
    if (ts.isTypeAssertionExpression(node)) { node = node.expression; continue; }
    return node;
  }
}

function parseArea(file) {
  const code = readFileSync(file, 'utf8');
  const sf = ts.createSourceFile(file, code, ts.ScriptTarget.Latest, true, ts.ScriptKind.TS);
  const pick = (name) => {
    for (const stmt of sf.statements) {
      const decl = ts.isVariableStatement(stmt)
        ? stmt.declarationList.declarations[0]
        : ts.isExportDeclaration(stmt) && stmt.declaration && ts.isVariableStatement(stmt.declaration)
          ? stmt.declaration.declarationList.declarations[0]
          : null;
      if (!decl || !decl.name || decl.name.text !== name) continue;
      const init0 = decl.initializer ? unwrap(decl.initializer) : null;
      if (!init0 || !ts.isObjectLiteralExpression(init0)) continue;
      const keys = [];
      for (const prop of init0.properties) {
        if (!ts.isPropertyAssignment(prop)) continue;
        const key = ts.isIdentifier(prop.name)
          ? prop.name.text
          : ts.isStringLiteral(prop.name)
            ? prop.name.text
            : null;
        if (key === null) continue;
        const init = prop.initializer;
        const text =
          ts.isStringLiteral(init) || ts.isNoSubstitutionTemplateLiteral(init)
            ? init.text
            : init.getText(sf);
        keys.push({ key, text });
      }
      return keys;
    }
    return [];
  };
  return { ru: pick('ru'), en: pick('en') };
}

const problems = [];

// --- Словари ---
const areas = readdirSync(AREAS)
  .filter((name) => name.endsWith('.ts'))
  .map((name) => join(AREAS, name));

const seen = new Map();
for (const file of areas) {
  const base = file.split(sep).pop().replace(/\.ts$/, '');
  const { ru, en } = parseArea(file);
  const ruKeys = new Set(ru.map((item) => item.key));
  const enKeys = new Set(en.map((item) => item.key));
  for (const key of ruKeys) {
    if (!enKeys.has(key)) problems.push(`${base}: ключ «${key}» есть в ru, но нет в en`);
  }
  for (const key of enKeys) {
    if (!ruKeys.has(key)) problems.push(`${base}: ключ «${key}» есть в en, но нет в ru`);
  }
  const prefixes = PREFIXES[base] ?? [base + '.'];
  for (const item of ru) {
    if (!prefixes.some((prefix) => item.key.startsWith(prefix))) {
      problems.push(
        `${base}: ключ «${item.key}» не начинается ни с одного из ${prefixes.join(', ')}`,
      );
    }
    if (seen.has(item.key)) {
      problems.push(`ключ «${item.key}» повторяется: ${seen.get(item.key)} и ${base}`);
    } else {
      seen.set(item.key, base);
    }
  }
}

// --- Остатки русского в коде ---
for (const file of walk(SRC)) {
  const rel = relative(ROOT, file).split(sep).join('/');
  if (rel.startsWith(DICT_PREFIX)) continue;
  if (ALLOW.some((item) => rel.endsWith(item.file))) continue;
  const code = readFileSync(file, 'utf8');
  for (const hit of leftovers(code)) {
    problems.push(`${rel}:${hit.line} — ${hit.text}`);
  }
}

if (problems.length) {
  console.error('Сторож языка: надписи ещё не переведены или словари разошлись.');
  for (const problem of problems) console.error('  ' + problem);
  console.error(`\nВсего замечаний: ${problems.length}`);
  process.exit(1);
}

console.log('Сторож языка: словари совпали, русских надписей в коде не осталось.');
