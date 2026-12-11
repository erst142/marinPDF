// Плоский конфиг ESLint.
//
// ## Почему он есть
//
// В проекте уже стояло семнадцать пометок `eslint-disable-next-line
// react-hooks/exhaustive-deps`, но самого линтера не было: пометки ничего не
// делали, а правило, которое они отключали, никто не проверял. Линтер
// поставлен — и теперь эти пометки работают.
//
// ## Правила
//
// Набор узкий и осознанный: `typescript-eslint` без правил оформления и
// `react-hooks` — то, что действительно ломает работу. Правил вроде
// «запретить `any`» здесь нет: в проекте `any` встречается в местах, где
// тип честно неизвестен, и запрет превратился бы в требование писать
// `unknown` с приведением вручную — работа без пользы.
//
// `no-unused-vars` оставлен, но с оговоркой про `_`: переменная с
// подчёркиванием в начале считается намеренно неиспользуемой.

import js from '@eslint/js';
import globals from 'globals';
import reactHooks from 'eslint-plugin-react-hooks';
import reactRefresh from 'eslint-plugin-react-refresh';
import tseslint from 'typescript-eslint';

export default tseslint.config(
  {
    // Точечные файлы — служебные: `.github`, черновики, временные пробы.
    // В ESLint 9 они больше не игнорируются по умолчанию, и линтер падал на
    // файле, который кто-то создал и удалил прямо во время обхода.
    ignores: ['dist', 'node_modules', 'src-tauri', 'coverage', '**/.*'],
  },
  {
    files: ['**/*.{ts,tsx}'],
    extends: [js.configs.recommended, ...tseslint.configs.recommended],
    languageOptions: {
      ecmaVersion: 2022,
      globals: globals.browser,
    },
    plugins: {
      'react-hooks': reactHooks,
      'react-refresh': reactRefresh,
    },
    rules: {
      ...reactHooks.configs.recommended.rules,

      // Правила React Compiler (`set-state-in-effect`, `refs`, `immutability`)
      // выключены сознательно: они требуют переписывания компонентов, а не
      // правки на месте, и в текущем виде дали бы шестьдесят замечаний на
      // каждом запуске. Включать их стоит вместе с переписыванием — по одной
      // находке за раз, а не разом.
      'react-hooks/set-state-in-effect': 'off',
      'react-hooks/refs': 'off',
      'react-hooks/immutability': 'off',

      // Быстрое обновление в разработке: файл с компонентой и константой
      // обновляется целиком. На сборку это не влияет, а разбираться с
      // делением файлов ради подсказки редактора смысла нет.
      'react-refresh/only-export-components': 'off',

      '@typescript-eslint/no-unused-vars': [
        'error',
        { argsIgnorePattern: '^_', varsIgnorePattern: '^_' },
      ],
      // Ядро отдаёт ошибку строкой, и разбор строки в интерфейсе — обычное
      // дело: без `any` здесь не обойтись, приведение придётся писать руками
      // в каждом месте.
      '@typescript-eslint/no-explicit-any': 'off',

      // Неразрывные пробелы после предлогов из одной буквы и перед знаком
      // процента — часть русской типографики в строках, а не случайность. В
      // строках, шаблонах и тексте JSX они разрешены; в синтаксисе кода
      // неразрывный пробел по-прежнему ловится — там он всегда ошибка.
      'no-irregular-whitespace': [
        'error',
        { skipStrings: true, skipTemplates: true, skipJSXText: true },
      ],
    },
  },
);
