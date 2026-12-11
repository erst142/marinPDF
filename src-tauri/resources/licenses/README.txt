Лицензии сторонних компонентов, которые уходят в поставку

Эта папка едет вместе с программой: установщик кладёт её рядом с
исполняемым файлом. Здесь лежат тексты лицензий тех чужих компонентов,
которые физически входят в поставку, — их условия требуют воспроизводить
при распространении бинарника.

pdfium/                        лицензии библиотек, из которых собран PDFium
                               (abseil, highway, icu, harfbuzz, freetype,
                               libjpeg-turbo, libpng, lcms, libopenjpeg,
                               simdutf, zlib, llvm-libc, dragonbox,
                               fast_float, agg). Взяты из архива
                               bblanchon/pdfium-binaries, сборка 8125.
                               Сам PDFium — BSD-3-Clause, его текст лежит
                               рядом, в resources/pdfium-LICENSE.txt.

onnxruntime-LICENSE.txt        MIT, Microsoft Corporation. Движок инференса:
                               бинарник скачивается при сборке крейтом ort
                               и грузится из таблицы импорта программы.

DirectML-LICENSE.txt           MIT, Microsoft Corporation. Провайдер
                               исполнения DirectML для ONNX Runtime.

Полный список ВСЕХ сторонних компонентов — вместе с лицензией каждого —
лежит в исходниках: licenses/THIRD_PARTY_LICENSES.md. Его собирает
scripts/gen-third-party-licenses.mjs, править руками не нужно.
