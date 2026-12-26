# Предложения по сокращению

[К отчёту и методике](README.md) · Групп в реестре — 372.

Указана оценка числа строк до и после переработки. Риск относится к изменению поведения при правке. В каждом разделе предложения упорядочены по убыванию чистого сокращения.

Пути и строки относятся к локальному снимку `dc08ebc18e79`. Под заголовком каждой разобранной группы указаны места в снимке и доводы второй проверки.

Расчёт для всей группы дан в строках по формуле «исходные строки − замена = чистое сокращение». Все интервалы доступны в [таблице диапазонов](ranges.txt).

## Код без рабочего входа (15) · 1 967 стр.

### 13.01, P01 · Cargo не подключает старую копию тестов local\_ai

**1904 − 0 = 1904** · Убрать без замены · низкий риск.

`overlay-backend/src/tests.rs:1–1904`

13.01 У Cargo корень библиотеки src/lib.rs (overlay-backend/Cargo.toml:12–13). Модуль local\_ai объявлен в overlay-backend/src/lib.rs:47, его #\[cfg(test)\] mod tests подключает src/local\_ai/tests.rs (overlay-backend/src/local\_ai.rs:4030–4031). Туда входят все 82 имени функций сиротской копии и ещё 11. Отдельной цели, include! или #\[path\] для копии нет. Упоминание в overlay-backend/AGENTS.md:33 можно удалить из перечня. Те же точки входа у 66b0de06, ba45f0ef и 489d2db3. В 00fcf5c9 копии уже нет.

P01 Корень библиотеки задан в overlay-backend/Cargo.toml:12-17. Он подключает local\_ai (overlay-backend/src/lib.rs:47), а #\[cfg(test)\] в overlay-backend/src/local\_ai.rs:4030-4031 подключает local\_ai/tests.rs. Прямого подключения старого файла через цель Cargo, генерацию, CI или проверку исходников нет. В активном файле сохранены все 74 тестовых имени и добавлены ещё 9. Сравнение тел выявило 8 изменённых тестов и один помощник. Отличия дают разреженные файлы на Windows, дополнительные проверки отката Vision, платформенные имена файлов при замене движка и обновлённую проверку имени CUDA-архива Whisper в игнорируемом сетевом тесте. Упоминание в overlay-backend/AGENTS.md:33 устарело. В cshinoha 489d2db3 служба подключает крейт обычной path-зависимостью (suflyor-service/Cargo.toml:10), а INDEPENDENCE\_MANIFEST\_V7.json:2-7,44,574 описывает фиксированный архив исходников форка. Его копия нужна для сверки именно этого архива. Требования сохранить такой путь в новых исходниках основного проекта нет. Windows, macOS и Omarchy упаковывают готовый overlay-host (scripts/slint-installer.nsi:56, slint-experiment/scripts/build-macos-app.sh:94, scripts/install-omarchy-plugin.sh:62).

### 28.02 · Локальный IconSlot окна вопроса нигде не создаётся

**19 − 0 = 19** · Убрать без замены · низкий риск.

`slint-experiment/ui/text_ask.slint:20–38`

IconSlot закрыт внутри text\_ask.slint и там только объявлен. Заголовок использует импортированный WindowHeader (slint-experiment/ui/text\_ask.slint:17,99–105). Ни реэкспорт в index.slint, ни генерация по экспортированным корням не дают потребителя закрытому компоненту. Другие IconSlot объявлены отдельно.

### 26.04 · Внутренние настройки старого меню LockChip остались после выноса окна

**10 − 0 = 10** · Убрать без замены · низкий риск.

`slint-experiment/ui/overlay_bar.slint:201` · `slint-experiment/ui/overlay_bar.slint:207–208` · `slint-experiment/ui/overlay_bar.slint:210` · `slint-experiment/ui/overlay_bar.slint:935` · `slint-experiment/ui/overlay_bar.slint:937–938` · `slint-experiment/ui/overlay_bar.slint:1385` · `slint-experiment/ui/overlay_bar.slint:1387–1388`

Оба LockChip (overlay\_bar.slint:930–940,1380–1390) открывают меню через menu-opened. Сам LockChip вызывает этот callback для мыши и доступности (218,272). Поля managed/mode и mode-selected после переноса окна не участвуют. Публичные одноимённые точки корня обслуживают QML (BarPanel.qml:39,119) и остаются. Генератор читает только экспортированные корни и глобалы (main.rs:44–55).

### 21.36 · Заявка на создание карточки хранит невостребованную подсказку о мониторе

**10 − 1 = 9** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/tile_controller.rs:598–604` · `slint-experiment/src/bin/overlay_host/tile_controller.rs:800` · `slint-experiment/src/bin/overlay_host/tile_controller.rs:1289` · `slint-experiment/src/bin/overlay_host/tile_controller.rs:1310`

Поле приватно, структура передаётся только внутри бинарника (tile\_controller.rs:472,591–607,787,1304). Размещение читает global\_tile\_monitor (overlay\_host\_windows.rs:2597–2599, tile\_window.rs:356–362). В опубликованных версиях и проверенных форках нет потребителя этого поля извне. Сохранить параметр \_monitor для интерфейса и тип MonitorHint для других вызовов.

### 23.26 · Скопированный текст триггера нигде не читается

**5 − 0 = 5** · Убрать без замены · низкий риск.

`slint-experiment/src/slint_session.rs:1431–1434` · `slint-experiment/src/slint_session.rs:1809`

Отдельный String из match нигде не передаётся. После объявления читателей нет, let \_ не выполняет полезной операции. Для журнала используется trigger\_kind (:1403–1409), для промпта исходный trigger (:1438–1455), для подписи shown\_question (:1506). В 18 проверенных внешних деревьях те же объявление и let \_.

### 23.01, 16.03 · Флаг перезапуска доходит до точки входа и там отбрасывается

**3 − 0 = 3** · Упростить · средний риск.

`slint-experiment/src/bin/overlay_host/app_bootstrap.rs:7` · `slint-experiment/src/bin/overlay_host/app_bootstrap.rs:68` · `slint-experiment/src/bin/overlay_host_windows.rs:511`

23.01 Сам аргумент ОС нужен для перезапуска (bar\_tray.rs:76–112, app\_bootstrap.rs:26–32). Дальнейшее поле приватного модуля бинарника (overlay\_host\_windows.rs:52–53) только читается в неиспользуемую переменную :511. В 18 просмотренных внешних деревьях, включая служебные ветки 489d2db3 и 00fcf5c9, то же единственное чтение.

16.03 Поле читается только здесь и копирует bool без эффекта. app\_bootstrap.rs:26–32 использует исходный флаг для ожидания прежнего экземпляра, а соседнее поле \_singleton на 512 удерживает ресурс. Удаление согласовать с полем и инициализатором app\_bootstrap.rs:7,68. В сохранённых версиях 66b0de06, ba45f0ef, 489d2db3 и 00fcf5c9 это также локальная переменная точки входа.

### 16.31 · При перемещении панели на macOS координаты курсора считываются впустую

**3 − 0 = 3** · Убрать без замены · низкий риск.

`slint-experiment/src/bin/overlay_host_windows.rs:4906` · `slint-experiment/src/bin/overlay_host_windows.rs:4908–4909`

cursor\_pos на macOS создаёт временный CGEvent для чтения координат (win32.rs:1263–1267, native/macos/screen.rs:93–96, screen.m:51–64). Значения нигде не используются. begin\_drag самостоятельно получает NSApp.currentEvent (native/macos/window.m:38–45), а drag\_update выполняется раньше. Удаление не затрагивает другие вызовы cursor\_pos.

### 26.05 · Неиспользуемые заготовки длительности и прозрачности

**3 − 0 = 3** · Убрать без замены · низкий риск.

`slint-experiment/ui/metrics.slint:84` · `slint-experiment/ui/metrics.slint:91–92`

metrics.slint:16–20,78–92 и таблица плана описывают резерв для будущих поверхностей. В проверенных версиях и форках нет реального чтения. Экспорт Metrics создаёт записи схемы и методы адаптера, однако ни генератор, ни упаковка не требуют три конкретных токена. Переснять схему и поправить упоминания в комментариях вместе с удалением полей.

### 37.07 · Два Win32-импорта остались без вызовов

**3 − 0 = 3** · Убрать без замены · низкий риск.

`scripts/get_hwnd_rect.ps1:11` · `scripts/get_tile_rect.ps1:6` · `scripts/sim_click.ps1:16`

get\_hwnd\_rect снимает координаты фиксированных точек через WindowFromPoint (:24–35). get\_tile\_rect обходит окна через EnumWindows и PID (:14–35). sim\_click двигает курсор через SetCursorPos и посылает только нажатие и отпускание (:19–33). Проверил ручную связку со slint-mcp-ui-audit, члены Add-Type и версии форков. Вызовы одноимённого GetCursorPos в Rust относятся к своему импорту Win32. Потребителей удаляемых членов этих PowerShell-классов не нашёл.

### 10.10 · В буфере STT сохраняется время конца, которое нигде не читается

**2 − 0 = 2** · Убрать без замены · низкий риск.

`overlay-backend/src/stt.rs:499` · `overlay-backend/src/stt.rs:666`

Поле есть только у приватного буфера с Default, его единственная запись перезаписывает предыдущее значение. Расчёт начала использует текущий AudioChunk, а сериализуемый TranscriptEvent получает start\_ts\_ms (overlay-backend/src/stt.rs:342-347,496-516,568-574,662-669,1061-1066). В сервисном форке поле тоже только записывается (external/489d2db3/overlay-backend/src/stt.rs:499,675).

### 37.06 · Диагностика окон создаёт неиспользуемый список и пишет значение перед перезаписью

**2 − 0 = 2** · Убрать без замены · низкий риск.

`scripts/find_overlay_windows.ps1:1` · `scripts/find_overlay_windows.ps1:18`

Скрипт вручную перечисляет окна через Win32. Делегат читает $script:targetPids только после присваивания фактических PID (:17–27). До этого цикл лишь пишет пустой массив. Выход полностью строится из $script:found (:21, 42, 47–48), а у $results нет читателя в доступных ручных сценариях и обвязке. После удаления обеих строк область script и сам делегат сохраняются.

### 16.17 · В Linux озвучка читает обычный буфер обмена и отбрасывает результат

**4 − 3 = 1** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host_windows.rs:2987` · `slint-experiment/src/bin/overlay_host_windows.rs:3021` · `slint-experiment/src/bin/overlay_host_windows.rs:3043–3044`

Под Linux значение saved только переносится между замыканиями и отбрасывается на 3044. win32.rs:1492–1495 через native/linux/clipboard.rs:7–11 запускает синхронный \`wl-paste\` с двухсекундным тайм-аутом ещё до 3083. Озвучка читает отдельное PRIMARY на 3035–3036. Три cfg оставляют снимок для Windows/macOS, где он нужен при неудачном копировании и штатном восстановлении.

### 29.10 · Настройки Omarchy объявляют неиспользуемое свойство macos

**1 − 0 = 1** · Убрать без замены · низкий риск.

`omarchy-plugin/SettingsView.qml:16`

SettingsLayer.qml:69–75 и tools/remote-ui/preview/SettingsFixture.qml:34 передают рамке win и service. Динамический Loader тоже передаёт только их (omarchy-plugin/SettingsView.qml:222–232). TabInterface.qml и TabStealth.qml на 13–17 получают Platform.is-macos из service.client.globals. Чтения константы рамки в снимке или проверенных форках не найдено.

### 35.13 · Путь плана вычисляется и больше не читается

**1 − 0 = 1** · Убрать без замены · низкий риск.

`.claude/hooks/plan-progress-check.ps1:18`

Хук зарегистрирован на Write/Edit в .claude/settings.json:53–63 и работает при маркере (plan-progress-check.ps1:12–15). При отдельном запуске -File начатый путь planFile никуда не передаётся. План распознаётся по полю события, счётчик сбрасывается через counterFile (plan-progress-check.ps1:24–42). Удаление присваивания сохраняет оба действия.

### 35.17 · Чтение флага detached не влияет на очистку worktree

**1 − 0 = 1** · Убрать без замены · низкий риск.

`scripts/post-release-cleanup.ps1:44`

Read-Worktrees возвращает свойство detached вместе с path и head, но оба внутренних потребителя используют только path, head и branch (scripts/post-release-cleanup.ps1:188–217,233–235). При detached поле branch по-прежнему отсутствует, а решение по ancestry использует тот же head. Внешнего вывода объекта в CLI нет.

## Повтор логики (142) · 2 493 стр.

### 33.01 · Одна шкала исходного PCM и один алгоритм подачи в WSOLA

**420 − 32 = 388** · Упростить · высокий риск.

`suflyor-teratts/src/playback.rs:52–55` · `suflyor-teratts/src/playback.rs:57–127` · `suflyor-teratts/src/playback.rs:352–356` · `suflyor-teratts/src/playback.rs:358–385` · `suflyor-teratts/src/playback.rs:387–426` · `suflyor-teratts/src/playback_macos.rs:40–43` · `suflyor-teratts/src/playback_macos.rs:60–61` · `suflyor-teratts/src/playback_macos.rs:76–133` · `suflyor-teratts/src/playback_macos.rs:260–264` · `suflyor-teratts/src/playback_macos.rs:266–293` · `suflyor-teratts/src/playback_macos.rs:295–333` · `suflyor-tts/src/playback_macos.rs:40–43` · `suflyor-tts/src/playback_macos.rs:60–61` · `suflyor-tts/src/playback_macos.rs:63–120` · `suflyor-tts/src/playback_macos.rs:247–251` · `suflyor-tts/src/playback_macos.rs:253–280` · `suflyor-tts/src/playback_macos.rs:282–320`

Шкала PCM, откат курсора при SEEK/SPEED и подача в WSOLA совпадают по действиям во всех четырёх файлах. Сохранить реализацию Piper/WASAPI (suflyor-tts/src/playback.rs:52–55,67–126,350–423) в общем исходном модуле двух исполняемых файлов. Момент очистки истории оставить в транспорте. WASAPI чистит её после вывода (340–343), CPAL перед заполнением очереди (suflyor-tts/src/playback\_macos.rs:487–519, suflyor-teratts/src/playback\_macos.rs:497–529). В 420 строках диапазонов 406 непустых. Около 32 строк на импорты, cfg, доступ тестов к курсору и подключение обоих потребителей в scripts/git-gate-native.ps1:71–74. #\[path\] позволяет сохранить Cargo.toml и lock-файлы, а также GPL-код за пределами отдельного MIT-крейта WSOLA. NSIS, macOS и Linux по-прежнему получают два бинарника (scripts/slint-installer.nsi:61–67, slint-experiment/scripts/build-macos-app.sh:59–62,95–96, scripts/install-linux.sh:62–72). В 489d2db3 используются те же транспорты и два отдельных EXE (external/489d2db3/scripts/build-slint-release.ps1:40–68).

### 33.02 · Одна реализация Windows-вывода для двух движков

**165 − 21 = 144** · Упростить · высокий риск.

`suflyor-teratts/src/playback.rs:17` · `suflyor-teratts/src/playback.rs:19–25` · `suflyor-teratts/src/playback.rs:27–40` · `suflyor-teratts/src/playback.rs:207–317` · `suflyor-teratts/src/playback.rs:319–350`

Различие уведомлений реально. В Piper ExitNotifier отправляет событие после лога и при раскрутке стека (suflyor-tts/src/playback.rs:57–65,141–147), в Tera вызов явный и до лога (suflyor-teratts/src/playback.rs:141–149). Сохранить обе обвязки start. Сам render\_loop с COM MTA, stereo F32, EventsShared, padding и завершением совпадает по исполняемым строкам (Piper 204–348, Tera 207–350). Оба исходника уже используют одинаковые вызовы WASAPI при закреплённых 0.26.0 и 0.25.0 (suflyor-tts/Cargo.lock:1313–1315, suflyor-teratts/Cargo.lock:1280–1282, те же версии в external/e891082c). Подключение через #\[path\] оставляет исходник в контексте зависимости каждого бинарника, общий тип команд и PCM из 33.01. Из 166 физических строк 156 непустых, около 21 строки на объявления, импорты, видимость и доступ тестов к правилу EOS, с учётом общего маршрута CI из 33.01. Проверки нативных устройств и обоих lock-файлов остаются отдельными, как и выходные EXE (scripts/build-slint-release.ps1:40–70).

### 33.03 · Один набор операций над дескриптором воспроизведения

**141 − 29 = 112** · Упростить · высокий риск.

`suflyor-teratts/src/playback.rs:44–49` · `suflyor-teratts/src/playback.rs:163–195` · `suflyor-teratts/src/playback.rs:198–205` · `suflyor-teratts/src/playback_macos.rs:31–35` · `suflyor-teratts/src/playback_macos.rs:37` · `suflyor-teratts/src/playback_macos.rs:216–248` · `suflyor-teratts/src/playback_macos.rs:251–258` · `suflyor-tts/src/playback_macos.rs:31–35` · `suflyor-tts/src/playback_macos.rs:37` · `suflyor-tts/src/playback_macos.rs:203–235` · `suflyor-tts/src/playback_macos.rs:238–245`

Общие поля, операции над каналами и атомиками, stop и Drop повторяются в четырёх сборках (эталон suflyor-tts/src/playback.rs:43–50,160–202). Общий тип можно объявить один раз на бинарник через исходный модуль и оставить локальные inherent impl для start. Поле failed и его чтение нужны CPAL (suflyor-tts/src/playback\_macos.rs:36,158–161,199–201), их можно перенести с cfg. При тайм-ауте CPAL не ждёт незавершённый поток (185–194), прежний стартовый handle остаётся локальным. Заглушка Piper и тестовая подстановка Player Tera (suflyor-tts/src/main.rs:25–27, suflyor-teratts/src/main.rs:127–138,701–746) остаются отдельными. В диапазонах 123 непустые строки. Около 29 физических строк на объявления, поля с нужной видимостью, импорты, cfg и перенос failed, без второй обвязки stop/join и без зависимости от другого движка. Тип команды учитывается в 33.01.

### 02.09 · Четыре платформенных модуля повторяют общие типы PCM

**98 − 6 = 92** · Упростить · средний риск.

`overlay-backend/src/audio_linux.rs:6` · `overlay-backend/src/audio_linux.rs:17` · `overlay-backend/src/audio_linux.rs:21–46` · `overlay-backend/src/audio_macos.rs:36` · `overlay-backend/src/audio_macos.rs:45–46` · `overlay-backend/src/audio_macos.rs:75–106` · `overlay-backend/src/audio_unavailable.rs:12` · `overlay-backend/src/audio_unavailable.rs:20–53`

Оставить определения из audio.rs:47–86 в общем модуле и переэкспортировать прежние имена из четырёх cfg-веток (overlay-backend/src/lib.rs:8–24). Совпадают поля, типы, derives и сериализация AudioSource как mic/system. Linux сохраняет Deserialize для Device (audio\_linux.rs:55–62), нативные указатели и CaptureHandle остаются платформенными. Форк 489d2db3 уже переэкспортирует собственные типы IPC (audio\_macos.rs:75), и его служба читает TranscriptLine из JSON (suflyor-service/src/main.rs:1272–1275). При переносе в форк нужно сохранить его derives. В этом снимке достаточно прежнего пути и формата.

### 17.35 · Вспомогательные окна пять раз устанавливают одинаковые обработчики перетаскивания

**84 − 9 = 75** · Упростить · средний риск.

`slint-experiment/src/bin/overlay_host/aux_windows/archive.rs:840–861` · `slint-experiment/src/bin/overlay_host/aux_windows/help_palette.rs:135–154` · `slint-experiment/src/bin/overlay_host/aux_windows/text_ask.rs:142–161` · `slint-experiment/src/bin/overlay_host/aux_windows/transcript.rs:1445–1466`

Пять блоков проводят один и тот же путь: отдельные слабые ссылки для двух событий, на macOS \`begin\_drag\`, затем прежние \`grab\_hwnd\`/\`drag\_begin\`/\`drag\_update\` (\`help\_palette.rs:52–71,135–154\`, \`text\_ask.rs:142–161\`, \`archive.rs:840–861\`, \`transcript.rs:1445–1466\`). У типов окон нет общего API этих callbacks, но локальный макрос с явным аргументом окна сохраняет типизацию и \`cfg\`. QML двигает оболочку через отдельный \`AuxLayer.qml:49–61\`. Стоимость — четыре строки рамки макроса и пять вызовов, оригинальное тело справки сохранено.

### 37.12 · Интерактивная QA держит собственный транспорт Slint MCP

**90 − 17 = 73** · Упростить · средний риск.

`scripts/macos-mcp-interactive-qa.py:22–35` · `scripts/macos-mcp-interactive-qa.py:39–41` · `scripts/macos-mcp-interactive-qa.py:49–58` · `scripts/macos-mcp-interactive-qa.py:69–78` · `scripts/macos-mcp-interactive-qa.py:81–101` · `scripts/macos-mcp-interactive-qa.py:119–126` · `scripts/macos-mcp-interactive-qa.py:133–140` · `scripts/macos-mcp-interactive-qa.py:147–154` · `scripts/macos-mcp-interactive-qa.py:161–168`

Публичные connect, call и call\_json в scripts/slint\_mcp.py:54–119 покрывают инициализацию, JSON/SSE, ошибки MCP и декодирование кадров. Общий клиент принимает нынешний URL с позиционным портом. В 35f775c5 и 529cd410 ручной вход с портом уже использует этот импорт (там scripts/macos-mcp-interactive-qa.py:16, 76–92). Для отдельного переноса надо сохранить последовательность, имена и вывод снимков. Старый вывод serverInfo (:78) потребует вернуть данные initialize из общего connect, если он нужен в журнале. Оценка в 17 строк включает вызовы и вывод; выбор целей остаётся отдельной задачей 37.11.

### 22.22 · F8, F9 и PTT независимо подключают закрытие, закрепление и разворот

**90 − 30 = 60** · Упростить · средний риск.

`slint-experiment/src/bin/overlay_host/tile_ask.rs:458–496` · `slint-experiment/src/bin/overlay_host/vision_capture.rs:670–706` · `slint-experiment/tests/settings_download_lifecycle.rs:64–65` · `slint-experiment/tests/settings_download_lifecycle.rs:67` · `slint-experiment/tests/settings_download_lifecycle.rs:75–78` · `slint-experiment/tests/settings_download_lifecycle.rs:89–95`

Закрепление, разворот и основное закрытие совпадают. F9 добавляет три строки журнала, F8 делает предварительный abort (22.23). Сохранить шаблон PTT:154–189 как общее подключение, оставить журнал только на пути F9, закрепление и разворот можно подключать отдельно от закрытия. При переносе обновить оба теста исходного текста settings\_download\_lifecycle.rs:59–101, сохранив проверку удаления по sequence и отмены по tile-id. 0.42 RC2 уже переиспользует wire\_answer\_close и переносит pin/maximize в wire\_tile\_drag (external/e891082c: tile\_window.rs:240–259,484–517), но там остановка озвучки перенесена в контроллер. В снимке сохранить порядок PTT:160–171. Архив и Undo чтения имеют другой контракт.

### 02.12 · Платформенные тесты повторяют проверки общего преобразования PCM

**65 − 8 = 57** · Упростить · средний риск.

`overlay-backend/src/audio_macos.rs:1228–1235` · `overlay-backend/src/audio_macos.rs:1237–1242` · `overlay-backend/src/audio_macos.rs:1251–1259` · `overlay-backend/src/audio_macos.rs:1275–1308` · `overlay-backend/src/audio_unavailable.rs:152–159`

До 02.10 и 02.11 каждый тест защищает свою скомпилированную копию. После выноса перенести сохраняемые тесты из audio.rs:874–888,905–911,919–954,971–979 рядом с общими функциями, чтобы macOS gate (scripts/git-gate-macos.sh:44–49) их тоже запускал. В RMS-тесте Windows дополнительно проверяется тихий сигнал. Оставить macOS :1244–1249 с проверками нуля и отрицательного коэффициента, Linux :665–670 и проверки нативных символов macOS :1054–1083. Цена включает оболочки и импорты двух общих тестовых модулей.

### 33.04 · Одинаковый линейный ресемплер в двух CPAL-транспортах

**56 − 8 = 48** · Упростить · высокий риск.

`suflyor-teratts/src/playback_macos.rs:335–379` · `suflyor-teratts/src/playback_macos.rs:381–391`

57 физических строк совпадают побайтно с suflyor-tts/src/playback\_macos.rs:322–378, включая фазу, проход без преобразования при равных частотах и обработку края блока. Общий исходник, подключённый только в CPAL, потребует около 8 строк модулей, импорта и видимости, без новых зависимостей. Piper оставляет вызов под mutex (537–549), Tera обрабатывает звук до захвата mutex (suflyor-teratts/src/playback\_macos.rs:559–575). Отдельного теста ресемплера в двух модулях вывода нет. Если добавить проверку результата на стыке при исправлении 33.12, её достаточно разместить у общей реализации.

### 34.04 · Сканирование формы языкового тега записано трижды

**58 − 13 = 45** · Упростить · низкий риск.

`suflyor-teratts/src/textnorm.rs:136–140` · `suflyor-teratts/src/textnorm.rs:142–169` · `suflyor-teratts/src/textnorm.rs:177–200` · `suflyor-teratts/src/textnorm.rs:222`

Одинаковая форма токена: '&lt;', необязательный '/', две строчные ASCII-буквы и '&gt;'. Сохранить обход suflyor-teratts/src/textnorm.rs:296–319, сделать его ленивым итератором позиций и читать первый токен при ensure\_language\_tags. Так validate\_language\_tags сохраняет отказ при первом неверном теге и не накапливает все токены в Vec. Стек, правила ru/en и обработка литералов вроде Vector&lt;T&gt; остаются у валидатора (173–229,417–427). Нормализация всё ещё отдельно собирает интервалы для чисел (278–293). Около 13 физических строк на ленивую обвязку и три вызова.

### 02.10 · macOS и запасная реализация повторяют вычисление RMS

**42 − 4 = 38** · Упростить · средний риск.

`overlay-backend/src/audio_macos.rs:605–625` · `overlay-backend/src/audio_unavailable.rs:90–110`

Оставить формулу и must\_use из audio.rs:633–654 в общем модуле для Windows, macOS и запасной ветки. Совпадают порядок суммы, делитель, sqrt и обработка тишины. Прежний audio::rms\_dbfs нужен диагностике (diagnostics.rs:876,903), примеру (overlay-backend/examples/audio\_capture\_probe.rs:118–123) и службе 489d2db3 (suflyor-service/src/main.rs:1048–1050). Linux использует другую последовательность расчёта (audio\_linux.rs:529–540), её сохраняем из-за пороговых сравнений. Цена рассчитана при общем модуле из 02.09.

### 20.18 · Мастер повторяет всю проверку микрофона из диагностики

**58 − 20 = 38** · Упростить · средний риск.

`slint-experiment/src/bin/overlay_host/wizard.rs:272–329`

Сохранить алгоритм diagnostics.rs:864–888. В обоих вызовах совпадают guard, его освобождение сразу после записи, пустая запись, граница −45 dBFS и тексты успеха. Параметры общего помощника включают устройство, язык, подпись кнопки и обработчик ошибки, чтобы журнал сохранил исходные метки. Отправка результата остаётся в каждом окне. Аудиовкладка даёт иной ответ при тишине (settings\_controller.rs:429–440). У 489d2db3 разные IPC-операции и контракты (suflyor-service/src/main.rs:545–564, 1025–1055), сокращение относится только к снимку.

### 16.13 · Повтор полного преобразования Markdown в модель Slint

**40 − 4 = 36** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host_windows.rs:2213–2222` · `slint-experiment/src/bin/overlay_host_windows.rs:3734–3743` · `slint-experiment/src/bin/overlay_host_windows.rs:3781–3790` · `slint-experiment/src/bin/overlay_host_windows.rs:3833–3842`

Во всех четырёх местах обычный markdown::parse и тот же перенос kind, text, display\_text, lang и marked=false. Сохраняемый to\_md\_blocks на 384–386,394–405 возвращает тот же Vec, а последующее оборачивание в ModelRc остаётся у вызывающих сторон. Потоковое разбиение 388–391,2586 использует иной парсер и в сокращение не входит.

### 18.31 · Обработка событий скачивания повторяется в трёх фоновых задачах

**55 − 19 = 36** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_local_ai.rs:1362–1389` · `slint-experiment/src/bin/overlay_host/settings_local_ai.rs:1554–1580`

Проверены три обработчика в settings\_local\_ai.rs:1254–1286, 1362–1389, 1554–1580. Совпадают перенос события в UI, формат байтов и игнорирование Gpu. При объединении передать сеттер статуса и необязательную запись шкалы. У модели дробь через f64 с приведением к f32, у Vision сразу f32, у обновления шкалы нет. Начальный установщик в 207–242 и перевод Strata требуют своих правил.

### 33.05 · Один перечень форматов и один вывод PCM по callback CPAL

**69 − 34 = 35** · Упростить · высокий риск.

`suflyor-teratts/src/playback_macos.rs:393–417` · `suflyor-teratts/src/playback_macos.rs:429–448` · `suflyor-teratts/src/playback_macos.rs:460–474` · `suflyor-teratts/src/playback_macos.rs:476–484`

У обоих CPAL 0.15.3 (suflyor-tts/Cargo.lock:209–211, suflyor-teratts/Cargo.lock:199–201), одинаковые выбор устройства/F32 и callback с нулём при пустой очереди и копированием на все каналы (suflyor-tts/src/playback\_macos.rs:380–404,416–435,445–469). Общие функции выбора и построения потока могут вернуть прежние ошибки, оставив отправку startup\_tx и play вызывающим. Piper подтверждает после play (471–478), Tera до play и отдельно ждёт предбуфер (suflyor-teratts/src/playback\_macos.rs:486–489,538–548). Источник переносится один раз, включая callback. Из 70 физических строк 68 непустых, около 34 строк на две сигнатуры, импорты, вызовы и прежнюю отправку ошибки. Сохраняются локальные очереди, блокировки, разные cfg и тест предбуфера (629–635). Для общего исходника не нужен отдельный CPAL-крейт с новыми манифестами или шаблонами.

### 34.01 · Общий нарезчик текста с отдельными лимитами Piper и Tera

**55 − 22 = 33** · Упростить · средний риск.

`suflyor-teratts/src/chunk.rs:7–11` · `suflyor-teratts/src/chunk.rs:13–32` · `suflyor-teratts/src/chunk.rs:34–39` · `suflyor-teratts/src/chunk.rs:41–54` · `suflyor-teratts/src/chunk.rs:56–59` · `suflyor-teratts/src/chunk.rs:67–72`

Тела sanitize и трёх стадий нарезки совпадают (suflyor-tts/src/engine.rs:218–283, suflyor-teratts/src/chunk.rs:7–72). Оставить одну реализацию с параметром лимита, локальные обёртки 350 и 120 и прежний порядок: Piper чистит перед synth (suflyor-tts/src/main.rs:235–248, suflyor-tts/src/engine.rs:64–67), Tera перед chunk\_text (suflyor-teratts/src/main.rs:263–265). 62 непустые строки против примерно 22 физических на подключения #\[path\], обёртки, параметры, доступ существующих тестов и маршрутизацию проверок обоих потребителей. Новый Cargo-пакет и объединение процессов для этого не нужны. В выпуске e891082c и в форке 489d2db3 тот же chunk.rs, назначения с тегами обрабатываются только в Tera.

### 04.30 · Тесты многократно создают один и тот же монофонический WAV

**46 − 13 = 33** · Упростить · низкий риск.

`overlay-backend/src/re_transcribe.rs:357–367` · `overlay-backend/src/re_transcribe.rs:415–425` · `overlay-backend/src/recorder.rs:1034–1046` · `overlay-backend/src/recorder.rs:1092–1102`

Четыре фикстуры одинаково записывают и финализируют mono i16 через hound. Использовать тестовый помощник из session\_audio.rs:322–334 с явной частотой: текущие тесты плеера задают 16000, recorder.rs и re\_transcribe.rs задают SAMPLE\_RATE. Сохранить точные наборы отсчётов, отдельный стереофайл другой частоты (re\_transcribe.rs:376–385) и порчу заголовков после finalize (recorder.rs:1047–1054,1103–1105).

### 20.21 · Шесть полей Vision повторяют один сценарий сохранения

**50 − 18 = 32** · Упростить · средний риск.

`slint-experiment/src/bin/overlay_host/settings_vision.rs:177–226`

Все шесть привязок остаются отдельными для Slint, QML и сгенерированной маршрутизации вызовов (remote\_ui/generated.rs:12362). В повторяющихся блоках отличается только поле и метка ошибки. Локальный макрос из тела 167–176 сохраняет trim, блокировку на сохранении и отсутствие значения в журнале. Каждая привязка остаётся одним вызовом макроса. В 489d2db3 такое связывание уже сделано через IPC (settings\_vision.rs:76–94), его обработку результата переносить не требуется.

### 06.20 · Linux настраивает сигнал завершения дочернего процесса в двух местах

**35 − 6 = 29** · Упростить · высокий риск.

`overlay-backend/src/local_ai.rs:3894–3928`

Обе ветки выполняют одинаковые no\_window, Linux pre\_exec, запуск через долгоживущий поток и назначение Windows Job Object (overlay-backend/src/local\_ai.rs:3836-3841,3857-3888,3894-3954). Оставить spawn\_owned. В launch\_hidden создать Command с прежним exe\_s, передать аргументы и три Stdio::null, затем вызвать spawn\_owned с контекстом имени программы. У Strata свои потоки и текущий каталог, она уже передаёт подготовленный Command (overlay-backend/src/local\_ai/strata.rs:661-669,1026-1031). Короткие curl и tar остаются на spawn\_hidden.

### 04.12 · Тесты закрытия вручную собирают работающий журнал второй раз

**35 − 6 = 29** · Упростить · низкий риск.

`overlay-backend/src/journal/tests.rs:5–6` · `overlay-backend/src/journal/tests.rs:8` · `overlay-backend/src/journal/tests.rs:10` · `overlay-backend/src/journal/tests.rs:91–93` · `overlay-backend/src/journal/tests.rs:95–113` · `overlay-backend/src/journal/tests.rs:117–120` · `overlay-backend/src/journal/tests.rs:146` · `overlay-backend/src/journal/tests.rs:151–153` · `overlay-backend/src/journal/tests.rs:183`

Тестовый open\_journal\_at дублирует создание того же канала, spawn\_writer и WriterState (journal/tests.rs:95–113; writer.rs:95–111). Journal::open\_in в отдельном tempfile с ненулевым лимитом оставит файл, а current\_path вернёт его для чтения. Разница в правах и стартовой метке не меняет утверждения о порядке строк, сбросе и повторном shutdown. Импорты Mutex, OpenOptions, Arc и mpsc в этом файле нужны только старой сборке.

### 18.29 · Повторяются шаги получения разрешения на перезапуск

**35 − 10 = 25** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_local_ai.rs:775–781` · `slint-experiment/src/bin/overlay_host/settings_local_ai.rs:1099–1105` · `slint-experiment/src/bin/overlay_host/settings_local_ai.rs:1401–1407` · `slint-experiment/src/bin/overlay_host/settings_local_ai.rs:1584–1590` · `slint-experiment/src/bin/overlay_host/settings_local_ai.rs:2926–2932`

Общий фрагмент из settings\_local\_ai.rs:248–256 клонирует семафор под AppState, отпускает этот Mutex и ждёт OwnedSemaphorePermit. Помощник должен сохранить именно такую границу, а разрешение удерживает вызывающий код. Захват для Vision оставить после скачивания в 1391–1409, для обновления перед заменой в 1584–1593, для ухода со Strata после запроса на остановку в 2919–2934.

### 01.10 · lock\_chip\_layout\_guard полностью дублирует lock\_chip\_geometry\_guard

**25 − 1 = 24** · Упростить · средний риск.

`.github/workflows/ci.yml:129` · `scripts/git-gate-macos.sh:67` · `scripts/git-gate-native.ps1:175` · `slint-experiment/tests/lock_chip_layout_guard.rs:1–22`

В overlay\_bar.slint:193–276 изображение на 249–253. lock\_chip\_geometry\_guard.rs:11–28 требует выравнивания именно внутри него. Его поиск заканчивается не позже границы из lock\_chip\_layout\_guard.rs:12–19. Во всех 17 доступных наборах проверок обе цели идут вместе. Удаление файла требует убрать три запуска, сохранив geometry в общей строке PowerShell. Перечень в tests/AGENTS.md:26,46–47 тоже следует обновить вне подсчёта кода.

### 02.11 · Windows и macOS выполняют одинаковую децимацию

**28 − 4 = 24** · Упростить · средний риск.

`overlay-backend/src/audio_macos.rs:985–1006` · `overlay-backend/src/audio_macos.rs:1013–1018`

Циклы и проверки совпадают с audio.rs:816–849, включая быстрый путь 3:1 и случай 02.04. Сохранить это тело в общем модуле из 02.09 под cfg Windows/macOS. Импорты оставят неизменными вызовы audio.rs:463,606,813 и audio\_macos.rs:591,798,941. У Linux 16 кГц задаёт parec (audio\_linux.rs:227–238). В master активная проверка выхода macOS тоже вызывает это преобразование (external/b780a6fd/overlay-backend/src/audio\_macos.rs:936–970). Исправление ratio &lt; 1 учитывается отдельно.

### 11.17 · Отправка SPEAK и откат поколения реализованы дважды

**27 − 6 = 21** · Упростить · средний риск.

`overlay-backend/src/tts.rs:969` · `overlay-backend/src/tts.rs:977` · `overlay-backend/src/tts.rs:996–1018` · `overlay-backend/src/tts.rs:1215` · `overlay-backend/src/tts.rs:1222`

Рабочие пути overlay-backend/src/tts.rs:969–1018 расходятся только в mark\_loading\_generation. У Tera фаза снимается по PLAYING (tts.rs:587–599, suflyor-teratts/src/main.rs:325–333), а Piper посылает STARTED и терминальное событие (suflyor-tts/src/main.rs:213–223,308–315). Сохранить тело со специализированной отметкой под условием self.kind и прежние два адреса и lock:1212–1224. Тогда ensure, регистрация до записи и условный откат выполняются в прежнем порядке, а каждая очередь остаётся у своего процесса.

### 05.41 · Результаты нескольких запросов собираются вручную по одному шаблону

**35 − 14 = 21** · Упростить · низкий риск.

`overlay-backend/src/persistence/sqlite_store.rs:194–198` · `overlay-backend/src/persistence/sqlite_store.rs:381–385` · `overlay-backend/src/persistence/sqlite_store.rs:400–404` · `overlay-backend/src/persistence/sqlite_store.rs:430–434` · `overlay-backend/src/persistence/sqlite_store.rs:489–493` · `overlay-backend/src/persistence/sqlite_store.rs:508–512` · `overlay-backend/src/persistence/sqlite_store.rs:632–636`

Все семь циклов в sqlite\_store.rs:194–198,381–385,400–404,430–434,489–493,508–512,632–636 собирают Vec и прерываются на первой ошибке преобразования строки. rows.collect::&lt;rusqlite::Result&lt;Vec&lt;\_&gt;&gt;&gt;() с прежним .context(...) в каждом месте сохраняет порядок, пустой результат и причину ошибки. По две строки на запрос. Цикл поиска таблиц в maintenance.rs:221–226 продолжает работу после ошибки, к нему замена неприменима.

### 24.16 · Определение прямоугольника монитора и его методы повторяются

**23 − 2 = 21** · Упростить · низкий риск.

`slint-experiment/src/win32.rs:1088–1110`

Win32 и POSIX описывают один набор полей, derives и методов ширины/высоты/ориентации (win32.rs:474–497,1088–1110), хотя систему координат задают разные перечислители. Вынести Windows-определение наверх и импортировать его в оба внутренних модуля. Тем самым linux/displays.rs:15,30, собственные тесты macOS на 1522–1530 и внешние Rust-вызовы сохраняют путь win32::MonitorRect. Перечисление и выбор монитора остаются платформенными.

### 29.07, 30.04 · Окно настроек дублирует передачу результатов фоновых задач из вкладки AI

**22 − 2 = 20** · Упростить · средний риск.

`omarchy-plugin/SettingsView.qml:32` · `omarchy-plugin/SettingsView.qml:36` · `omarchy-plugin/settings/TabAiProviders.qml:51` · `omarchy-plugin/settings/TabAiProviders.qml:69–87`

29.07 Различие в сроке жизни реально: Loader уничтожает страницу при смене вкладки (omarchy-plugin/SettingsView.qml:222–232). Обе копии отслеживают пять одинаковых статусов и требуют завершения обеих групп работ перед now-refresh-requested (SettingsView.qml:19–50 и settings/TabAiProviders.qml:21–43,69–87). Оставить эти действия в живой рамке и убрать у неё только условия activeTab. Сохранить пропуск первого снимка, Qt.callLater, свойства страницы для её строк и проверку результата связи в Rust (slint-experiment/src/bin/overlay\_host/settings\_local\_ai.rs:142–148). SettingsFixture.qml:34 также создаёт рамку.

30.04 Сегодня при tab 11 работают только подписки страницы, а вне неё только подписки рамки (SettingsView.qml:19–50). Удаление подписок страницы без снятия двух условий activeTab потеряет обновления. Единый наблюдатель рамки может сохранить initializedWin, отложенную пересылку, проверку обеих занятостей и охватить смену Loader. Четыре читаемые строки статуса можно оставить локальными привязками. Защита результата проверки остаётся в settings\_local\_ai.rs:142–148.

### 12.18 · Запись ключей повторяет атомарную замену файла

**38 − 19 = 19** · Упростить · средний риск.

`overlay-backend/src/credentials.rs:121` · `overlay-backend/src/credentials.rs:159–164` · `overlay-backend/src/credentials.rs:166–192` · `overlay-backend/src/credentials.rs:260–263`

Простой вызов paths::replace\_private не гарантирует ровно 0600 при строгом umask. Общую реализацию с NamedTempFile и persist в overlay-backend/src/paths.rs:115-125 можно сохранить, добавив к ней внутренний параметр точного режима и установку 0600 по открытому файлу только для credentials. Прежние вызовы сохраняют свои права. overlay-backend/src/credentials.rs:159-192 больше не нужен. В цену входят удаление лишнего импорта через замену, вызов помощника и замена проверки фиксированного .tmp на проверку содержимого временного каталога (overlay-backend/src/credentials.rs:240-264).

### 28.03 · Справка копирует общий контейнер для иконки

**20 − 1 = 19** · Упростить · низкий риск.

`slint-experiment/ui/help.slint:7–26`

Цвет и ширина по умолчанию различаются. Единственный экземпляр help.slint:97–103 задаёт tint, glyph-size, slot-width и slot-height явно. При пустом глифе совпадают размер, растяжение, центрирование и image-fit, при непустом этот экземпляр вообще не создаётся. Сохранить экспорт slint-experiment/ui/settings\_controls.slint:8–27 и добавить один импорт в справку.

### 08.22 · Два тестовых сервера отправляют один ответ одинаковым способом

**21 − 4 = 17** · Упростить · низкий риск.

`overlay-backend/src/ai/tests.rs:537–555` · `overlay-backend/src/ai/tests.rs:877` · `overlay-backend/src/ai/tests.rs:896`

Подмена вспомогательного сервера сохраняет один JSON-ответ с тем же Content-Type (tests.rs:537–555,564–596). Дополнительное чтение тела безопасно для двух вызовов: complete\_once отправляет конечный JSON (completion.rs:289–295), а ошибка отправки результата в отброшенный канал игнорируется (tests.rs:581–592). Оставить обе фикстуры и проверки причин, поменять только вызовы. Та же пара помощников есть в 0.40 и ветке 489d2db3.

### 18.30 · Формирование выбора llama.cpp многократно повторяет чтение четырёх полей

**24 − 7 = 17** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_local_ai.rs:1111–1114` · `slint-experiment/src/bin/overlay_host/settings_local_ai.rs:1116–1121` · `slint-experiment/src/bin/overlay_host/settings_local_ai.rs:2939–2946` · `slint-experiment/src/bin/overlay_host/settings_local_ai.rs:3034–3039`

Читать нужно один целостный Config. Конструктор выбора из model, quality, custom\_gguf и разобранного context совпадает с settings\_local\_ai.rs:1603–1610. Для восстановления после Strata оставить условие в 2935–2938. Для перехода на встроенный движок передавать локальную копию после исправления URL и состояния в 3030–3033. Пути, где старый context отдельно нужен для построения второго выбора, сохраняются.

### 25.08 · Демо повторно извлекает Win32 HWND

**18 − 1 = 17** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_spike.rs:25–26` · `slint-experiment/src/bin/overlay_spike.rs:81` · `slint-experiment/src/bin/overlay_spike.rs:199–213`

Демо сохраняет отложенный захват на 200 мс (overlay\_spike.rs:74–85) и свой эксперимент с прозрачностью. Его helper на 206–213 и slint-experiment/src/win32.rs:161–168 вызывают тот же метод &amp;slint::Window, извлекают тот же Win32 handle и одинаково возвращают ошибку. Внутри Windows-ветки достаточно прямого вызова общей функции от w.window().

### 26.14 · Три ветки заголовка Markdown различаются только размером и оттенком

**20 − 3 = 17** · Упростить · низкий риск.

`slint-experiment/ui/tile.slint:792–811`

В H1/H2/H3 совпадают source-text, display-text, wrap, вес и capture с индексом исходного блока (tile.slint:783–811). Общее условие 1–3 сохраняет Metrics.font-heading для H1, 15/13 px для H2/H3 и прежние цвета. Rust получает прежние byte offsets, QML и spike не используют эти экземпляры.

### 10.14 · Одинаковый захват блокировки продублирован у установщиков диаризации

**28 − 12 = 16** · Упростить · низкий риск.

`overlay-backend/src/diar_install.rs:33` · `overlay-backend/src/diar_install.rs:35` · `overlay-backend/src/diar_install.rs:37` · `overlay-backend/src/diar_install.rs:41–42` · `overlay-backend/src/diar_install.rs:48` · `overlay-backend/src/diar_install.rs:198` · `overlay-backend/src/diar_install.rs:581–582` · `overlay-backend/src/diar_install.rs:584` · `overlay-backend/src/nemotron_diar.rs:26–42` · `overlay-backend/src/nemotron_diar.rs:120`

Сохранить guard Pyannote и сделать его общим с параметром &amp;AtomicBool. У двух копий совпадают ошибка, AcqRel/Acquire при захвате и Release при Drop (overlay-backend/src/diar\_install.rs:33-49, overlay-backend/src/nemotron\_diar.rs:26-42). Каждый установщик передаёт собственный флаг и держит guard до конца операции. Тест сохраняет проверку второго захвата и освобождения, передавая отдельный локальный флаг (overlay-backend/src/diar\_install.rs:579-585). Оценка 12 строк включает сигнатуры, обращения к флагу, вызовы и адаптацию теста.

### 14.16 · Возобновление многократно хеширует одни и те же готовые файлы ещё до загрузки

**32 − 17 = 15** · Упростить · средний риск.

`overlay-backend/src/mlx_install.rs:334` · `overlay-backend/src/mlx_install.rs:339–348` · `overlay-backend/src/mlx_install.rs:500–501` · `overlay-backend/src/mlx_install.rs:506` · `overlay-backend/src/mlx_install.rs:510` · `overlay-backend/src/mlx_install.rs:528–541` · `overlay-backend/src/mlx_install.rs:811` · `overlay-backend/src/mlx_install.rs:834` · `overlay-backend/src/mlx_install.rs:924`

При возобновлении с готовыми файлами и без ненулевой частичной загрузки их хеши считаются трижды ещё до цикла загрузки (mlx\_install.rs:334–348,456–472,499–541). Один обход может вернуть остаток для диска, сумму готовых файлов и длину первого ненулевого .part. Для диска учитываются все .part, а для прогресса только первый. Для полностью скачанного .part сохраняется проверка хеша (514–525), для готового файла сохраняется повторная проверка прямо перед пропуском (349–360). Стоимость включает 3 обновления тестов бюджета и сохранение проверок сложения (336–338,508–509,811,834,924).

### 26.13 · Строка последней реплики и цвет источника повторяются в трёх режимах

**29 − 14 = 15** · Упростить · средний риск.

`slint-experiment/ui/overlay_bar.slint:1437–1446` · `slint-experiment/ui/overlay_bar.slint:1540–1558`

Цвет источника и одинаковый Text подтверждаются на overlay\_bar.slint:1178–1200,1428–1446,1540–1558. Первая точка имеет отдельную семантику доступности (1186–1188), поэтому её индикатор оставить. Переиспользовать текст во всех трёх местах и индикатор без доступного имени в двух остальных. Fixture BarFixture.qml:25–26 подаёт те же корневые свойства и не зависит от внутренней разметки.

### 09.16 · Правило выбора экрана повторено в пяти местах

**20 − 5 = 15** · Упростить · низкий риск.

`overlay-backend/src/runtime.rs:181–184` · `overlay-backend/src/runtime.rs:211–214` · `overlay-backend/src/runtime.rs:1380–1383` · `overlay-backend/src/runtime.rs:1436–1439` · `overlay-backend/src/runtime.rs:1546–1549`

monitor\_hint\_from на runtime.rs:1071–1077 возвращает те же значения для None, пустой строки, пробелов и имени. Пять вызовов могут взять тот же preferred\_monitor.as\_deref() с тем же моментом чтения настроек, без новых блокировок и перестановки клонирования. Останутся исходные экраны для разбора, уведомления, обеих веток F3 и F6.

### 18.28 · Повторяется получение и сброс флага отмены

**25 − 10 = 15** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_local_ai.rs:1246–1250` · `slint-experiment/src/bin/overlay_host/settings_local_ai.rs:1352–1356` · `slint-experiment/src/bin/overlay_host/settings_local_ai.rs:1543–1547` · `slint-experiment/src/bin/overlay_host/settings_local_ai.rs:2779–2783` · `slint-experiment/src/bin/overlay_host/settings_local_ai.rs:2907–2911`

В шести обработчиках settings\_local\_ai.rs:200–204, 1246–1250, 1352–1356, 1543–1547, 2779–2783, 2907–2911 общий Arc клонируется под Mutex и сбрасывается с Relaxed после захвата busy. Вынести ровно эти действия, сохранить порядок и флаг, устанавливаемый отменой в 567–571. Замер скорости использует Release/Acquire (settings\_model\_speed.rs:74–80, 109, 137) и остаётся на своём пути.

### 22.27 · Одиннадцать функций установки схемы повторяют одно правило с Theme

**32 − 17 = 15** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/window_lifecycle.rs:507` · `slint-experiment/src/bin/overlay_host/window_lifecycle.rs:510–539` · `slint-experiment/src/bin/overlay_host/window_lifecycle.rs:701`

Одинаковый вызов Scheme зафиксирован в 507–539. Theme остаётся привязан к каждому окну. Сгенерированные реализации Global для всех 11 типов видны в remote\_ui/generated.rs:16562–16678, build.rs:32–39 выбирает схему. Обобщить сохранённое выражение 508 с for&lt;'a&gt; Theme&lt;'a&gt;: slint::Global&lt;'a, W&gt;. При сохранении существующих имён через 11 алиасов нужен ещё menu.as\_ref() на 701, потому что lock\_menu хранит Rc. У форков ddc855c8/dbe22823 есть дополнительная поверхность в WindowRegistry, список их окон не переносить вслепую.

### 11.18 · STOP содержит две копии работы с одной структурой Sidecar

**21 − 7 = 14** · Упростить · средний риск.

`overlay-backend/src/tts.rs:1298–1300` · `overlay-backend/src/tts.rs:1317–1334`

Две ветки STOP в overlay-backend/src/tts.rs:1298–1336 используют одинаковый Sidecar, одинаково обрабатывают ошибку lock и выполняют одинаковое тело. Выбрать Option&lt;&amp;Mutex&lt;Sidecar&gt;&gt; по target и сохранить первую реализацию под тем же lock, включая снимок активного поколения, tracker и запись STOP. Сохранить ветку TARGET\_NONE и последующее условное снятие активности на 1337. Такое сокращение отдельно от исправления 11.02 и не меняет очередность команд, ответов и очистки.

### 13.08 · Две macOS-пробы повторяют проверку и чтение одного формата WAV

**23 − 9 = 14** · Упростить · низкий риск.

`overlay-backend/examples/stt_macos_lifecycle_probe.rs:171` · `overlay-backend/examples/stt_macos_probe.rs:29–49` · `overlay-backend/examples/stt_macos_probe.rs:75`

Обе macOS-цели одинаково открывают, читают и отклоняют пустой или неверно закодированный WAV (overlay-backend/examples/stt\_macos\_probe.rs:29–49, overlay-backend/examples/stt\_macos\_lifecycle\_probe.rs:51–70). Timing дополнительно делит число сэмплов на частоту, уже проверенную на равенство 16 000. Перенести сохранённый lifecycle-валидатор в общий модуль в подкаталоге examples, доступный обеим целям под macOS cfg. Это сохраняет отдельные CLI, код 2 вне macOS, диагностику WAV и формат фаз. Публичный load\_wav\_pcm (overlay-backend/src/re\_transcribe.rs:137–145) вводит предел длины и допускает пустой файл. Оценка 9 строк включает объявления модуля, импорт, правку видимости и вызовы.

### 18.27 · Захват блокировки локальной операции скопирован в семь обработчиков

**28 − 14 = 14** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_local_ai.rs:722–725` · `slint-experiment/src/bin/overlay_host/settings_local_ai.rs:1081–1084` · `slint-experiment/src/bin/overlay_host/settings_local_ai.rs:1233–1236` · `slint-experiment/src/bin/overlay_host/settings_local_ai.rs:1343–1346` · `slint-experiment/src/bin/overlay_host/settings_local_ai.rs:1531–1534` · `slint-experiment/src/bin/overlay_host/settings_local_ai.rs:2765–2768` · `slint-experiment/src/bin/overlay_host/settings_local_ai.rs:2882–2885`

Совпадает только получение Arc local\_ai\_busy из AppState и вызов LocalAiBusyGuard::try\_acquire, исходный блок в settings\_local\_ai.rs:184–189. Оставить ранние выходы и UI-проверки у вызывающих. Общая функция должна отпускать Mutex AppState после клонирования и возвращать guard, который переезжает в каждый рабочий поток. Сохраняются атомарный захват и освобождение при Drop из app\_state.rs:116–134.

### 22.28 · Отдельное обновление счётчика при «Закрыть все» повторяет основное

**15 − 1 = 14** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/window_lifecycle.rs:705–710` · `slint-experiment/src/bin/overlay_host_windows.rs:3455–3456` · `slint-experiment/src/bin/overlay_host_windows.rs:3464–3468` · `slint-experiment/src/bin/overlay_host_windows.rs:3491–3492`

WindowRegistry и обработчик close-all берут клоны одного Rc tiles (overlay\_host\_windows.rs:2680–2683,3449–3456). После v.clear() заимствование снято на 3479. Общий refresh\_open\_tiles обновляет тот же open-tiles и сбрасывает каскад даже при недоступной панели. Вызвать его после очистки вне проверки weak.upgrade, сохранить сброс tiles\_spawned и can\_restore\_tile. Удалить создание лишнего клона registry и старый поясняющий комментарий.

### 26.08 · Логотип заголовка повторно реализован в настройках

**17 − 3 = 14** · Упростить · низкий риск.

`slint-experiment/ui/settings_controls.slint:29–44` · `slint-experiment/ui/settings_panel.slint:25`

Обе декларации совпадают вплоть до пути SVG и tint (controls.slint:59–74, settings\_controls.slint:29–44). В Settings используется прежнее имя и прежние привязки на 839–841. settings\_controls не выводит компонент через index.slint, QML использует другой набор. В controls.slint:57–58 обновить утверждение о локальной копии.

### 29.05 · Виджет и всплывающая панель повторяют правила подготовки статуса

**22 − 8 = 14** · Упростить · низкий риск.

`omarchy-plugin/BarWidget.qml:49–70`

У панели и виджета разное вычисление recording/sessionActive и свои цвет, запасная строка и обход при stealth-fault (omarchy-plugin/BarPanel.qml:27–30,95–102 и BarWidget.qml:39–47,72–82). Логика внутри функций совпадает для всех входов, в том числе для неизвестного статуса. Перенести BarPanel.qml:71–94 в общий JS с явными status, recording, sessionActive, paused и переводчиком. Оба вызова сохраняют свои исходные значения.

### 02.16 · Оба потока macOS одинаково передают готовый чанк в очередь

**37 − 24 = 13** · Упростить · средний риск.

`overlay-backend/src/audio_macos.rs:939–975`

После накопления порога обе копии делают одинаковые преобразование, clear, отметку общего времени, try\_send и учёт потерь (audio\_macos.rs:796–832,939–975). Отличаются метка журнала, AudioSource и Stream. Общий помощник на основе микрофонного блока возвращает признак закрытия очереди, оба цикла доходят до своего teardown (:835–839,978–982). TCC, нативное кольцо, перезапуск маршрута и Pending/Running остаются у соответствующих потоков (:761–794,895–937). Политику Windows с общим stop (audio.rs:490–494) не переносить.

### 06.21 · Две платформенные ветки читают один и тот же список имён архива

**15 − 2 = 13** · Упростить · средний риск.

`overlay-backend/src/local_ai.rs:3133–3134` · `overlay-backend/src/local_ai.rs:3154–3166`

Обе ветки читают -tf тем же выбранным tar, одинаково обрабатывают ошибку и проверяют все имена. Оставить блок 3135-3144 общим, перенести Linux cfg и открывающую скобку перед 3146. Linux-проверка ссылок остаётся после проверки имён и до -xf (overlay-backend/src/local\_ai.rs:3146-3152,3168-3179,3196-3231). Набор проверок в каждой платформенной сборке сохраняется.

### 23.20 · Отмена трёх задач при старте сессии написана дважды

**18 − 5 = 13** · Упростить · средний риск.

`slint-experiment/src/slint_session.rs:468–476` · `slint-experiment/src/slint_session.rs:513–521`

Оставить условие capture.is\_some() и сброс сборщика :466–467. Вынести только три отмены из stop\_session:1841–1849 в функцию над &amp;mut SlintRuntime. Порядок take и abort в обоих повторах совпадает. Вызвать до drop старого устройства, повторно после успешного захвата права и в stop\_session. Это покрывает и QA без capture. В оценке сигнатура, закрытие и три вызова.

### 31.12 · Повтор оболочки заголовка вспомогательных окон

**35 − 22 = 13** · Упростить · средний риск.

`omarchy-plugin/views/small/Surface.qml:6–7` · `omarchy-plugin/views/small/Surface.qml:66–98`

Есть различия: archive/Header.qml:14–44 рисует иконку, обрезает заголовок и масштабирует заметку от ширины ряда, а small/Surface.qml:66–97 переносит заголовок, берёт ширину всего окна и выбирает callback. Общий Header можно параметризовать с прежними значениями по умолчанию для ArchiveView/TranscriptView. Surface оставляет рамку, FocusScope, Esc и возврат фокуса (19–54). Простая подмена без параметров меняет поведение.

### 02.13 · Три цикла Windows одинаково декодируют f32 little-endian

**18 − 5 = 13** · Упростить · низкий риск.

`overlay-backend/src/audio.rs:593–601` · `overlay-backend/src/audio.rs:801–809`

Оставить цикл audio.rs:451–459 в приватном помощнике. Все три входа чистят очередь перед вызовом WASAPI и одинаково извлекают полные группы из четырёх байтов. Политики ошибок чтения различаются (:440–447,589–592,797–800) и остаются снаружи. Linux читает s16le с переносом неполной пары между чтениями (audio\_linux.rs:287–301), его декодер отдельно.

### 08.20 · Два преобразования Unix-времени в ту же григорианскую дату

**16 − 3 = 13** · Упростить · низкий риск.

`overlay-backend/src/ai/tools.rs:602` · `overlay-backend/src/ai/tools.rs:606–618` · `overlay-backend/src/ai/tools.rs:730–731`

today\_utc получает только текущие Unix-секунды, до эпохи уже подставляет 0 (tools.rs:596–603). На этом диапазоне рабочих системных дат оба расчёта дают ту же UTC-дату; различие i64/i32 для года проявляется за пределами системных дат. journal/time.rs:75–93 доступен из этого crate и считает UTC без применения московского смещения (оно в 26–30). Сохранить обе контрольные даты 730–731, направив проверки на общий расчёт. В ddc855c8 и dbe22823 календарная копия тоже закрыта внутри tools.rs, journal/time.rs остаётся общим.

### 17.37 · Расшифровка дважды заполняет свойства окна и подключает действия

**17 − 4 = 13** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/aux_windows/transcript.rs:1406–1410` · `slint-experiment/src/bin/overlay_host/aux_windows/transcript.rs:1412–1423`

\`transcript.rs:1369–1386\` и 1406–1423 заполняют одинаковые заголовок, признаки и модель, а затем подключают четыре группы обработчиков в том же порядке с теми же захватами. Локальное \`FnOnce(&amp;TranscriptWindow)\` с двумя местами вызова подходит, поскольку ветка переиспользования возвращается на 1391. Для точного порядка свойств оставить установку темы в обеих ветках: при первом создании после темы, но до заполнения, выставляется \`Platform\` на 1404–1405. Создание, закрытие, перетаскивание и показ остаются на своих местах.

### 27.20 · Одинаковый список и пояснение reasoning у двух провайдеров

**26 − 13 = 13** · Упростить · низкий риск.

`slint-experiment/ui/settings_panel.slint:2905–2930`

Разметка и шесть значений совпадают (settings\_panel.slint:2829–2854,2905–2930), индекс и callback различаются. Общей группе оставить интервал Metrics.space-sm как у SettingsCard (settings\_controls.slint:103–112), передать индекс через &lt;=&gt; и сохранить раздельные события. Codex берёт свой список и остаётся отдельно. Цена с двумя подключениями и декларациями ближе к 13 строкам.

### 34.03 · Одинаковые правила общей части манифеста и размеров файлов

**35 − 23 = 12** · Упростить · средний риск.

`suflyor-teratts/src/manifest.rs:44–66` · `suflyor-teratts/src/manifest.rs:84–95`

JSON уже один (overlay-backend/src/teratts\_install.rs:38, suflyor-teratts/src/manifest.rs:18). Совпадают проверки ревизии, пустого списка, пути, наличия пина и размера (teratts\_install.rs:77–94,138–153). У обеих схем поля ManifestFile идентичны (51–59 и manifest.rs:26–34). Общий исходный модуль с этим типом, validate(revision, files) и check\_sizes(files, dir) позволяет оставить публичное имя через реэкспорт, оба JSON-контейнера, URL-шаблон и marker. Около 23 физических строк на декларации, импорты, сигнатуры, вызовы и проверку двух потребителей, без новой Cargo-библиотеки. Тесты обоих API сохраняются (manifest.rs:195–225, teratts\_install.rs:507–516). Ветвление Missing/Broken для Settings (teratts\_install.rs:119–133, slint-experiment/src/bin/overlay\_host/settings\_voice.rs:54–71) и проверка хэша при загрузке (teratts\_install.rs:380–419) остаются у установщика. Поставка использует весь исходный checkout, как уже требует include\_str!.

### 18.02 · Две одинаковые процедуры вывода списка моделей

**16 − 4 = 12** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_ai.rs:611–626`

Асинхронный каталог требует сверки URL, токена и модели под текущим чтением конфигурации в settings\_ai.rs:527–535. Ручной выбор берёт текущий список окна в 605–610. После model\_catalog оба одинаково создают VecModel и сначала ставят модель списка, затем индекс. Вынести только запись из 536–547, удерживая чтение конфигурации в первой ветке и сохраняя порядок сеттеров.

### 21.31 · В голосовом и текстовом запросах дважды извлекается текст для журнала

**18 − 6 = 12** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/tile_ptt.rs:413–430`

Совпадение с tile\_ask.rs:726–743 полное, вплоть до выбора первой текстовой части Parts. Общая функция берёт срез и возвращает пару String. У каждого вызова остаётся свой purpose. Нельзя подменить обработкой из tile\_copy.rs:50–61, там соединяются все части. В оценке сигнатура, возврат и оба обращения.

### 26.09 · Размеры IconSlot заново задаются его собственными значениями по умолчанию

**12 − 0 = 12** · Убрать без замены · низкий риск.

`slint-experiment/ui/overlay_bar.slint:117–119` · `slint-experiment/ui/overlay_bar.slint:314–316` · `slint-experiment/ui/overlay_bar.slint:397–399` · `slint-experiment/ui/overlay_bar.slint:414` · `slint-experiment/ui/overlay_bar.slint:807` · `slint-experiment/ui/overlay_bar.slint:1312`

У всех указанных IconSlot действует одно определение overlay\_bar.slint:22–39. Свои 12×12 на 412–413,805–806,1310–1311 остаются. В этих местах удаляется только повтор слота 22. Отдельные IconSlot настроек и помощи имеют другие значения, а доступность определяется на родительской кнопке.

### 14.17, 19.28 · Настройки повторяют размеры из каталога файлов и ещё раз выбирают те же числа

**16 − 5 = 11** · Упростить · средний риск.

`slint-experiment/src/bin/overlay_host/settings_mlx.rs:26–31` · `slint-experiment/src/bin/overlay_host/settings_mlx.rs:291–295` · `slint-experiment/src/bin/overlay_host/settings_mlx.rs:305–309`

14.17 Роли уже возвращают одни и те же три ID (settings\_mlx.rs:15–23), а суммы файлов совпадают с тремя числами (mlx\_install.rs:232–235,756–767). total\_size может суммировать закреплённые размеры из catalog\_model, а populate использовать результат напрямую, как обработчики выбора (settings\_mlx.rs:244,273). Форматирование и его числовые примеры остаются (66–68,328–332), как и статическая проверка этих примеров и переведённых подписей (macos\_settings\_guard.rs:448–453, settings\_panel.slint:2675–2678,3565–3568).

19.28 Единственный источник размера — Role::total\_size в settings\_mlx.rs:25–31. Повторные сравнения возвращают те же числа даже при любом индексе вне нуля. Достаточно двух прямых присваиваний. Тесты с литералами в 330–332 и статическая проверка macos\_settings\_guard.rs:452–453 остаются.

### 34.05 · Сброс состояния запроса Tera записан в трёх завершениях

**18 − 7 = 11** · Упростить · средний риск.

`suflyor-teratts/src/main.rs:345–353` · `suflyor-teratts/src/main.rs:373–381`

Во всех трёх случаях игрок забирается и останавливается первым, атомарное поколение сбрасывается последним (suflyor-teratts/src/main.rs:229–237,345–353,373–381). Разный порядок обнуления обычных полей между ними не наблюдается извне. Выделить reset\_active из close\_active, возвращать старый id, оставить DONE/FAILED в вызывающих ветках. on\_playback\_done по-прежнему проверяет id и читает failed до stop (368–385), при частичном успехе остаётся EOS (355–358). Сохраняются тесты остановки, позднего callback и частичного успеха (985–995,1092–1100).

### 16.19 · Одинаковая сборка параметров локальной модели

**16 − 5 = 11** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host_windows.rs:1283–1290` · `slint-experiment/src/bin/overlay_host_windows.rs:4682–4689`

Из трёх точек host идут одинаковые поля Config в один ManagedLlamaChoice::from\_config с тем же разбором профиля. Сохранить выражение 1119–1126 в функции от &amp;Config и вызывать её под исходной блокировкой в каждом месте. Исправления выбора модели на 1112–1118 и 4679–4681 остаются на своих местах.

### 17.36 · Одинаковое оформление и фокус четырёх вспомогательных окон

**17 − 6 = 11** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/aux_windows/archive.rs:864–870` · `slint-experiment/src/bin/overlay_host/aux_windows/text_ask.rs:166–172` · `slint-experiment/src/bin/overlay_host/aux_windows/transcript.rs:1468–1470`

У справки (\`help\_palette.rs:72–81\`), архива, ввода вопроса и расшифровки один порядок: флаг панели задач, скругление, фокус. \`window\_lifecycle.rs:275–280,304–310,340–345\` принимает один и тот же тип декоратора и вызывает его в одинаковой фазе показа. Вынести тело справки в функцию с \`HWND\` и оставить четыре вызова. Специфичная позиция ввода вопроса и отсутствие фокусировки у палитры (\`text\_ask.rs:162–165\`, \`help\_palette.rs:193–199\`) объясняют, почему объединяются только эти четыре декоратора.

### 29.08 · Настройки и вспомогательные окна дублируют обработчик перемещения

**20 − 10 = 10** · Упростить · средний риск.

`omarchy-plugin/SettingsLayer.qml:43–62`

Оба обработчика проверяют идентификатор и экран, применяют одни и те же пределы, обновляют смещения и отправляют одинаковую геометрию в том же порядке (omarchy-plugin/AuxLayer.qml:49–68 и SettingsLayer.qml:43–62). Их можно держать в одном QML-объекте с двумя Connections и параметром поверхности, сохранив блок из AuxLayer. Размеры, отдельный focusRequested, имена слоёв и обработка Escape остаются у поверхностей. Около 10 строк на объявление, импорты и два экземпляра помимо переносимого блока.

### 04.01 · Списки конспектов и разборов одинаково перебирают имена файлов

**15 − 5 = 10** · Упростить · низкий риск.

`overlay-backend/src/conspect.rs:400–414`

В conspect.rs:338–352 и 400–414 совпадают обработка ошибок каталога, пропуск отдельных ошибок, фильтр по последнему расширению и преобразование stem с заменой невалидных символов. Общий обход принимает каталог и расширение. Обе публичные обёртки нужны архиву (aux\_windows/archive.rs:140–141,178–179) и IPC форка (external/489d2db3/suflyor-service/src/main.rs:2518–2526). Проверка содержимого и наличие файла остаются разными операциями.

### 07.20 · Две реализации разрешения относительного пути в настройках Strata

**12 − 2 = 10** · Упростить · низкий риск.

`overlay-backend/src/local_ai/strata.rs:125–136`

Оставить config\_path в strata\_vision.rs:19–32 и дать ему видимость pub(super). На strata.rs:124 вернуть Some(vision::config\_path(dir, cfg, exe)). Значение cwd по умолчанию и правила абсолютного пути одинаковы. Модуль подключён без cfg на 23–25. Особый разбор ссылки на компонент и проверки на 138–170 сохраняются.

### 16.18 · Условия запуска управляемых движков повторены в нескольких местах

**20 − 10 = 10** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host_windows.rs:1278–1282` · `slint-experiment/src/bin/overlay_host_windows.rs:1323–1327` · `slint-experiment/src/bin/overlay_host_windows.rs:1441–1445` · `slint-experiment/src/bin/overlay_host_windows.rs:1465–1469`

Предикаты для llama.cpp и Strata можно разделить и вынести, оставив разные чтения конфигурации и повторные проверки после захвата lifecycle. Оставить буквальное условие обновления на 1235–1237: macos\_settings\_guard.rs:278–289 проверяет его внутри конкретного блока, замена там потребовала бы изменения теста. Остальные копии эквивалентны первым условиям на 1103–1107 и 1196–1200. Общий cfg\_is\_managed\_local включает другие случаи.

### 18.20 · Повторно собран обработчик прогресса Strata

**15 − 5 = 10** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_local_ai.rs:2952–2966`

В settings\_local\_ai.rs:2788–2802 и 2952–2966 совпадают источник перевода, отбрасывание пустого текста и отправка в GUI с повторным upgrade слабой ссылки. Вынести оригинальное замыкание в построитель с weak и ru. Аргументы и выбор между использованием работающего сервера и запуском в 2967–2970 остаются у вызывающего.

### 18.33 · Вручную дублируется перевод «Подготовка…»

**14 − 4 = 10** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_local_ai.rs:2774–2778` · `slint-experiment/src/bin/overlay_host/settings_strata_updates.rs:52–59` · `slint-experiment/src/bin/overlay_host/settings_strata_vision.rs:56`

Настройки установки, обновления и Vision Strata используют тот же флаг ru и SharedString, что preparing\_copy в settings\_local\_ai.rs:1730–1738. Модули Strata компилируются вместе с ним на Windows/Linux (overlay\_host\_windows.rs:257–262). Достаточно открыть функцию соседним модулям и вызвать её для трёх начальных статусов. Различающиеся сообщения о ходе операции остаются в своих обработчиках.

### 19.43 · Две проверки имени профиля повторяют оформление результата и сохранение

**25 − 15 = 10** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_controller.rs:981–985` · `slint-experiment/src/bin/overlay_host/settings_controller.rs:988–1007`

Общее правило в settings\_controller.rs:943–970 определяет ошибку имени, попытку записи только при изменении и локализованный ответ об отказе диска. Сохранить его в общем помощнике с параметрами операции и подписи. Добавление меняет активный профиль, переименование нет. Мутации Config и моменты обновления редактора остаются в своих обработчиках, чтобы объединение не мешало исправить 19.06. В 0.42 RC2 редактирование уже вынесено в profile\_editor.rs:123–174.

### 20.20 · Три обработчика обслуживания базы повторяют доставку результата и перечитывание памяти

**18 − 8 = 10** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/diagnostics.rs:668–676` · `slint-experiment/src/bin/overlay_host/diagnostics.rs:715–723`

Операции и их резервное копирование разные. После каждого результата, включая ошибку, эти блоки одинаково ставят db-repair-status, затем перечитывают память на потоке окна (diagnostics.rs:629–637, 668–676, 715–723). Первый блок служит телом общего помощника со слабой ссылкой и готовым сообщением. Сохранить порядок и вызов reload\_memory, иначе после очистки отображаются прежние строки (settings\_memory.rs:326).

### 06.22 · Установка и автозапуск формируют одинаковую команду Whisper

**16 − 7 = 9** · Упростить · средний риск.

`overlay-backend/src/local_ai.rs:791–792` · `overlay-backend/src/local_ai.rs:803` · `overlay-backend/src/local_ai.rs:2413–2425`

Оставить список аргументов из установщика (overlay-backend/src/local\_ai.rs:793-802) в общем запускателе с &amp;Path для exe и модели. Установка сохраняет contextual error и передаёт Err через ?, автозапуск по‑прежнему проверяет наличие модели и игнорирует Err (779-805,2406-2429). Оба запуска сохраняют адрес, порт и маршрут транскрипции. Внешние входы install/ensure\_servers и их вызывающие стороны, включая службу форка (external/489d2db3/suflyor-service/src/local\_ai\_rpc.rs:197,225,364), не меняются.

### 21.33 · Повтор и уточнение запускают одинаковый поток ответа и одинаково регистрируют его отмену

**40 − 31 = 9** · Упростить · средний риск.

`slint-experiment/src/bin/overlay_host/tile_followup.rs:854–855` · `slint-experiment/src/bin/overlay_host/tile_followup.rs:857–894`

Сопоставлены tile\_followup.rs:606–647 и :854–894. Одинаковы запуск, учёт, gated\_events, регистрация отмены и присваивание ai\_task. Удобно передать целый AiEndpoint, данные учёта и параметры потока группами. Цели журнала и диагностические сообщения оставить на местах. Подготовка MLX не переносится, проверка mlx\_lifecycle\_guard.rs:19 сохранится. Строка 856 посчитана отдельно.

### 03.26 · Проверка прав основного файла заново читает режим Unix

**10 − 1 = 9** · Упростить · низкий риск.

`overlay-backend/src/config/tests.rs:1939` · `overlay-backend/src/config/tests.rs:1947–1955`

Обе реализации под cfg(unix) читают метаданные того же пути и делают mode &amp; 0o777 (config/tests.rs:1936–1962). Помощник применяется к экспорту и резервной копии (1974,1978,1985,2006). Сохранить отдельный тест основной записи с ожиданием 0o600 и сообщением при несовпадении.

### 07.12 · Две платформы дословно повторяют выбор профиля памяти

**10 − 1 = 9** · Упростить · низкий риск.

`overlay-backend/src/local_ai/hardware_profile.rs:335` · `overlay-backend/src/local_ai/hardware_profile.rs:344–352`

На Windows и Linux обе ветви hardware\_profile.rs:336–343,345–352 запрашивают видеопамять, затем ОЗУ и одинаково пишут журнал. Сохранить 336–343 с общим cfg. Разные источники ОЗУ остаются на 288–321, особый путь macOS на 330–334.

### 10.15 · Построение HTTP-цели STT повторяется для живой записи и разовой расшифровки

**43 − 34 = 9** · Упростить · низкий риск.

`overlay-backend/src/stt.rs:429–445` · `overlay-backend/src/stt.rs:856–877` · `overlay-backend/src/stt.rs:882–883` · `overlay-backend/src/stt.rs:886–887`

Общий выбор цели может вернуть HTTP-адрес через Cow, заимствованный токен и модель либо каталог GigaAM. Сохранить Groq с Some даже для пустого ключа, Whisper с обрезанием завершающих слешей и None для пробельного bearer. Сам непустой bearer передаётся как есть. В живом режиме цель становится собственной для задач. Разовый сохраняет тело HTTP-ветки Whisper, клиент с 60 секундами и прежний вызов transcribe. Живой клиент оставляет 30 секунд, проверка подключения использует /models отдельно (overlay-backend/src/stt.rs:227-238,419-445,613-641,850-899). Оценка 34 строки включает тип, общий построитель, импорт и адаптацию обоих вызовов.

### 14.15 · Остановка MLX дважды объявляет один и тот же сброс состояния

**13 − 4 = 9** · Упростить · низкий риск.

`overlay-backend/src/mlx_runtime.rs:183–185` · `overlay-backend/src/mlx_runtime.rs:190–199`

Обе платформы меняют generation, active\_requests, last\_load\_ms и endpoint одинаково (mlx\_runtime.rs:182–201), включая перенос последнего адреса в clear\_endpoint (247–250). Только macOS имеет stdin и child (79–89). Общий сброс выполняется под тем же state, macOS изымает дескрипторы до освобождения state, а stop\_child ждёт завершения после освобождения (579–598). Вызовы stop и stop\_if\_idle сохраняют внешний lifecycle (177–180,204–218).

### 17.14 · Просмотр встречи заново преобразует Markdown в модель карточки

**10 − 1 = 9** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/aux_windows/archive.rs:911–920`

\`archive.rs:911–920\` и \`to\_md\_blocks\` (\`overlay\_host\_windows.rs:384–386,394–405\`) вызывают \`markdown::parse\` и создают одинаковые пять полей, включая \`display\_text\` и \`marked=false\`. Одна строка с \`crate::to\_md\_blocks(body\_md)\` оставляет установку модели и работу чтения вслух, включая вызов из палитры (\`help\_palette.rs:172–181\`). Потоковый вариант отличается и здесь не нужен. Экспортируемые свойства карточки сохраняются и при \`remote-ui\`.

### 20.22 · Три поля Whisper дублируют изменение и запись строки

**26 − 18 = 8** · Упростить · средний риск.

`slint-experiment/src/bin/overlay_host/settings_stt.rs:380–405`

Взять за основу settings\_stt.rs:367–379 и параметризовать callback и имя поля локальным макросом. Сохранить три регистрации, запирание на время записи, порядок действий при ошибке и запись только длины строки в байтах. Формат журнала сохранить, включая метку stt\_whisper\_bearer из образца проверки маскировки (diagnostics.rs:1474–1486). Сохранение GigaAM отдельно, там сброс кэша и обновление окна (settings\_stt.rs:352–364). В 489d2db3 три замены всё ещё привязаны к своему конфигу (settings\_stt.rs:534–568).

### 27.21 · Три встроенных модели используют одно правило кнопки и видимости

**42 − 34 = 8** · Упростить · средний риск.

`slint-experiment/ui/settings_panel.slint:437–442` · `slint-experiment/ui/settings_panel.slint:2455–2490`

Три строки каталога одинаково выбирают загрузку, установку, использование и Cancel (settings\_panel.slint:2437–2490). Данные обязаны сохранить исходный порядок, индекс, подсказку и наличие каждой версии. Тесты macos\_settings\_guard.rs:125–127,155–175,195–197 ищут буквальные вызовы с 0/1/2 и имена флагов. При переходе к данным надо обновить эти проверки, сохранив проверку, что каждый индекс доходит до действия. settings\_provider\_geometry.rs:99–129 реально вызывает загрузку 4B и отмену после фильтра.

### 30.10 · Один каталог сочетаний для справки и настроек

**23 − 15 = 8** · Упростить · средний риск.

`omarchy-plugin/views/HelpView.qml:20–25` · `omarchy-plugin/views/HelpView.qml:47–63`

TabHotkeys.qml:17–49 и HelpView.qml:20–25,47–63 совпадают по сочетаниям, порядку и преобразованиям. F4 имеет разные msgid, сохраняется отдельная подпись справки. Общий QML-компонент может использовать исходный список настроек и преобразование с переданными service и macos, сохранить два представления и проверку globalsRev. QML входит в хеш установки (install-omarchy-plugin.sh:76–89).

### 02.14 · Ручная запись и проверка микрофона одинаково настраивают клиент WASAPI

**15 − 7 = 8** · Упростить · низкий риск.

`overlay-backend/src/audio.rs:771–785`

Оставить порядок получения клиента, формата, события и запуска из audio.rs:563–578. Оба вызова используют 32-bit mono float, Capture и EventsShared с автопреобразованием. В wasapi 0.26 событие и клиент чтения владеют своими объектами (wasapi-0.26.0/src/api.rs:1315–1318,1393–1399). Перенос в пределах того же потока сохраняет COM, политику выбора Render/Capture и ошибку выбора микрофона (:525–554,763–769). Отсчёт микрофонной пробы начинается после старта (:787–791).

### 05.15 · Две тестовые заготовки создают один и тот же объект памяти

**15 − 7 = 8** · Упростить · низкий риск.

`overlay-backend/src/memory/summary_ref.rs:197–211`

В context\_builder.rs:210–224 и summary\_ref.rs:197–211 из одиннадцати полей различается только kind. Первую заготовку перенести в memory/mod.rs под cfg(test), параметризовать kind и оставить две локальные функции по три строки для answer и note. При таком переносе сохраняются варианты данных и отсутствует зависимость рабочей сборки от тестов.

### 15.21 · Парсер базы отдельно строит те же поля нижнего регистра

**11 − 3 = 8** · Упростить · низкий риск.

`overlay-backend/src/kb.rs:138–148`

src/kb.rs:57–68 принимает уже подготовленный ключ и заполняет те же поля. Создать запись через KBEntry::new, присвоить закрытое aliases и передать в out. Порядок строк, состав псевдонимов и сериализация сохраняются. Конструктор с пустыми псевдонимами остаётся доступен тестам app\_state.rs и одноимённым потребителям в 489d2db3 и семантических ветках.

### 18.22 · После обновления движка вручную повторено восстановление полей модели

**15 − 7 = 8** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_local_ai.rs:1674–1688`

После отката и после обновления возможны разные источники данных, зато пятёрка значений в settings\_local\_ai.rs:464–470 и 1645–1651 одинакова. Сеттеры и порядок в 521–544 и 1674–1688 совпадают вплоть до отдельного ресурсного предупреждения. Вынести запись из первого блока как функцию от снимка и root. Номер сборки и поддержку Vision из 1666–1670 оставить в обновлении.

### 23.16 · Прогрев AI пересобирает уже полностью разрешённый endpoint

**9 − 1 = 8** · Упростить · низкий риск.

`slint-experiment/src/slint_session.rs:64–71` · `slint-experiment/src/slint_session.rs:79`

Фильтр slint\_session.rs:60 допускает только local, под той же блокировкой config.rs:806–819 возвращает AiEndpoint с is\_local=true. Удалить пересборку и подставить ep в результат на :79. Для общих автоответов отдельно нужен is\_unmetered (slint\_session.rs:1204–1221).

### 24.10 · Два обработчика одинаково извлекают AppKit view

**10 − 2 = 8** · Упростить · низкий риск.

`slint-experiment/src/native/macos/status.rs:3` · `slint-experiment/src/native/macos/status.rs:21–28` · `slint-experiment/src/native/macos/window.rs:19`

В обеих функциях одни и те же raw-window-handle, проверка варианта AppKit и текст ошибки. Оба модуля включены одновременно на macOS (native/mod.rs:48–54), статус вызывает её синхронно перед FFI на status.rs:46–48. Сохранить window.rs:19–26 как pub(super), импортировать её в status.rs вместо raw\_window\_handle. Guard и освобождение статусного элемента в status.rs:30–38 остаются отдельно.

### 30.06 · Две одинаковые строки выбора голоса

**11 − 3 = 8** · Упростить · низкий риск.

`omarchy-plugin/settings/TabTts.qml:104–114`

Сервер действительно подставляет разные списки и доступность для Piper и Tera (settings\_controller.rs:1981–2026). Обе строки TabTts.qml:50–60,104–114 привязаны к одному текущему состоянию и отправляют одинаковый callback. Вынести первую строку в inline-компонент и оставить по экземпляру на прежних местах, чтобы сохранить порядок пояснений Tera, статусов и элементов фокуса.

### 06.23 · Выбор системного tar для Windows и macOS продублирован

**9 − 2 = 7** · Упростить · средний риск.

`overlay-backend/src/local_ai.rs:3075` · `overlay-backend/src/local_ai.rs:3077–3080` · `overlay-backend/src/local_ai.rs:3091–3094`

Оставить Linux с предпочтением /usr/bin/bsdtar. Для всех остальных платформ достаточно одной ветки с crate::download::system\_bsdtar. В Windows сохранены SystemRoot, проверка is\_file и запасной tar.exe, на macOS получается тот же tar (overlay-backend/src/download.rs:81-93, overlay-backend/src/local\_ai.rs:3074-3095). Обе точки вызова, preflight и извлечение, сохраняют прежний выбор.

### 26.11 · Один набор управления записью, таймером и паузой описан дважды

**42 − 35 = 7** · Упростить · средний риск.

`slint-experiment/ui/overlay_bar.slint:1333–1341` · `slint-experiment/ui/overlay_bar.slint:1343–1351` · `slint-experiment/ui/overlay_bar.slint:1353–1365` · `slint-experiment/ui/overlay_bar.slint:1367–1377`

Полная и компактная версии используют одинаковые привязки (overlay\_bar.slint:854–871,876–903,1333–1377). RecordBtn обрабатывает press и release внутри себя (417 и далее). Можно переиспользовать оформление через наследников RecordBtn и Chip, передать состояние и действия в каждом месте, сохранить условие паузы, разделители полной панели и порядок. Общие компоненты, обе расстановки и передача действий требуют около 35 строк сверх перенесённой разметки.

### 11.19 · Хост и установщик повторяют условие наличия голоса Piper

**9 − 2 = 7** · Упростить · низкий риск.

`overlay-backend/src/tts.rs:1626` · `overlay-backend/src/tts.rs:1637–1642` · `overlay-backend/src/tts.rs:1644` · `overlay-backend/src/tts_install.rs:99`

Хост сканирует и пользовательские папки (overlay-backend/src/tts.rs:1610–1634), установщик обходит закреплённые пакеты (tts\_install.rs:114–118,139–140,193). Обе ветки требуют tokens.txt как файл и запись с расширением onnx в одной папке, ошибки чтения трактуются как отсутствие. Можно открыть pack\_installed на уровне крейта и вызывать его из сканера, сохранив существующий набор кандидатов во всех точках. Порядок двух файловых проверок различается, но никакая из них не фиксирует состояние каталога на время другой. Загрузчик в отдельном процессе и требование 11.08 рассматриваются отдельно.

### 15.39 · Режим самопроверки вручную строит ту же пользовательскую реплику

**15 − 8 = 7** · Упростить · низкий риск.

`overlay-backend/src/vision.rs:185` · `overlay-backend/src/vision.rs:190–203`

Фиксированная просьба непуста, поэтому ветка подстановки в src/vision.rs:74–93 не срабатывает. Создать пользовательскую реплику общим конструктором и вставить неизменную системную на позицию 0. Получаются прежние роли, текст, URL и порядок частей для vision\_capture.rs:984 и службы 489d2db3 (main.rs:3431). Цена прямого insert состоит в возможном перераспределении вектора на две реплики.

### 07.37 · Обе функции восстановления состояния повторяют разбор настроек

**15 − 9 = 6** · Упростить · средний риск.

`overlay-backend/src/local_ai/model_state.rs:205–219`

Сохранить оба публичных входа model\_state.rs:184,201. Блок 185–195 можно вынести в частную функцию с параметром выбора модели. Её вызывают с разными проверками из 140 и 152, только после проверки адреса и пути. Сохранить вычисление обеих сторон \|. Проверенный вариант нужен settings\_local\_ai.rs:1158 и службе форка 489d2db3, local\_ai\_rpc.rs:164,220. Стоимость включает заголовок, подстановку и обе обёртки.

### 21.32 · Повтор и уточнение дважды снимают одни и те же настройки и отменяют прежнюю задачу

**23 − 17 = 6** · Упростить · средний риск.

`slint-experiment/src/bin/overlay_host/tile_followup.rs:702–714` · `slint-experiment/src/bin/overlay_host/tile_followup.rs:758–767`

Совпадают tuple настроек в tile\_followup.rs:504–516 и отдельные блокировки на :527–536. Сохранить два разных вызова по месту, включая проверку окна и установку нового адресата перед отменой в :724–757. Два коротких помощника для чтения и отмены не требуют менять размер критических секций. В оценке типы, возвраты и четыре обращения.

### 05.39 · В двух проверках выбора модели полностью повторяется заготовка хода

**10 − 4 = 6** · Упростить · низкий риск.

`overlay-backend/src/persistence/sqlite_store.rs:960–969`

В sqlite\_store.rs:933–942 и 960–969 одинаковы все поля, кроме переданных значений и захваченного идентификатора сеанса. Сохранить первую заготовку как тестовую функцию с аргументами id, ms, model. Оставить локальные вызовы и разные проверки на 953 и 976. У теста ничьей нет зависимости от набора для проверки частоты.

### 20.23 · Мастер дважды регистрирует один обработчик закрытия

**10 − 4 = 6** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/wizard.rs:538–547`

У finished и cancelled есть независимые источники события (wizard.slint:183, 231, 433, wizard.rs:394, 415), обе регистрации обязательны. Тела одинаково скрывают окно при живой слабой ссылке и затем обнуляют слот независимо от upgrade. Сохранить тело из 532–535 и регистрировать замыкание и его клон. Слабая ссылка и Rc клонируются, порядок hide и очистки сохраняется.

### 25.33 · Три операции Tray строят одинаковый дескриптор значка

**12 − 6 = 6** · Упростить · низкий риск.

`slint-experiment/src/tray.rs:353–358` · `slint-experiment/src/tray.rs:376–381`

Заполнение cbSize, hWnd, uID и нулей в tray.rs:216–221,353–358,376–381 описывает один значок и использует одинаковый HWND, различается лишь место получения handle. Вынести первый литерал в приватный конструктор, передавать HWND из каждой функции. Drop, hide и return\_focus сохраняют свои условия, порядок действий и Win32-команды. Расширенный NIM\_ADD на 392–405 остаётся самостоятельным. Оценка в 6 строк включает три вызова и обвязку перенесённого литерала.

### 29.06 · Три элемента панели одинаково прокручивают строку при получении фокуса

**17 − 11 = 6** · Упростить · низкий риск.

`omarchy-plugin/bar/RecordButton.qml:49–55` · `omarchy-plugin/bar/ToggleRow.qml:80–89`

Все три обработчика берут ближайший Flickable, переводят координату элемента в contentItem и ограничивают нижнюю прокрутку одинаково (omarchy-plugin/bar/ActionButton.qml:34–41, RecordButton.qml:49–55, ToggleRow.qml:81–88). Сохранить этот алгоритм из ActionButton в общем JS, передать элемент и оставить обработку потери фокуса RecordButton:45–47. Четырёх строк для отдельного JS недостаточно. Около 11 строк на импорты, параметры и вызовы помимо переносимого алгоритма.

### 30.05 · Ширина и отступы двух одинаковых контейнеров

**7 − 1 = 6** · Упростить · низкий риск.

`omarchy-plugin/settings/controls/SettingsButtonsRow.qml:2–3` · `omarchy-plugin/settings/controls/SettingsButtonsRow.qml:7–11`

У обоих RowLayout совпадают свойства (SettingsButtonsRow.qml:7–11, SettingsFieldRow.qml:7–11). Ширину детей назначает SettingsButton.qml:11–16. Чтобы сохранить экспорт и смысл имени для 23 вызовов и форков, SettingsButtonsRow можно сделать тонким наследником SettingsFieldRow. Сохраняются настройки spacing, произвольные дети и регистрация.

### 30.07 · Повтор шкалы загрузки в строке модели

**14 − 8 = 6** · Упростить · низкий риск.

`omarchy-plugin/settings/controls/LocalModelRow.qml:66–78` · `omarchy-plugin/settings/controls/SuflyorDownloadProgress.qml:10`

SuflyorDownloadProgress.qml:11–19 и LocalModelRow.qml:69–76 одинаково считают высоту, радиус и ограничение дроби. Различаются фон 0.15/0.16 и управление шириной. Перенести явную ширину общего компонента в его два вызова внутри колонок (TabStt.qml:110, TabScreenshots.qml:56). В ColumnLayout оставить Layout.fillWidth, прежний фон и условие видимости.

### 34.06 · Одна подготовка CPU-сессии для обычного старта и CUDA fallback

**12 − 6 = 6** · Упростить · низкий риск.

`suflyor-teratts/src/tera.rs:369–372` · `suflyor-teratts/src/tera.rs:401–407` · `suflyor-teratts/src/tera.rs:412`

CPU fallback использует те же builder и commit\_from\_file с теми же ошибками, что обычный CPU-путь (suflyor-teratts/src/tera.rs:369–372,408–411). Извлечь тело CPU, назвать Linux+CUDA selector load\_session и привязать CPU-функцию к имени load\_session через cfg для остальных сборок. Тогда промежуточный диспетчер исчезает, а сообщения о fallback и выборе CPU остаются на местах (367–374). CUDA-сессия с отдельными настройками провайдера (379–398) и загрузка динамического ort (76–85) сохраняются. Около 6 физических строк замены с учётом удаления диспетчера.

### 36.18 · Проверка зависимостей MLX дважды читает один исполняемый файл

**7 − 2 = 5** · Упростить · средний риск.

`slint-experiment/scripts/build-macos-app.sh:125–130` · `slint-experiment/tests/macos_app_packaging_guard.rs:144`

Оба прохода дают одному и тому же otool -L один и тот же MLX EXE и берут первое поле после заголовка. Между ними dot\_clean работает с метаданными, а lipo проверяет Swift-библиотеки (slint-experiment/scripts/build-macos-app.sh:125–137). Второй проход неизбежно включает suflyor-mlx и отклоняет те же посторонние префиксы, дополнительно разрешая только существующие пути в комплекте (139–171). Исчезает ранний текст отказа, общего успешного вывода это не меняет. В guard заменить строку 144 на проверку otool -L для owner, сохранив явное требование обхода MLX и библиотек.

### 05.40 · В тестах ремонта есть частная копия общего подсчёта строк

**7 − 2 = 5** · Упростить · низкий риск.

`overlay-backend/src/persistence/maintenance.rs:476–480` · `overlay-backend/src/persistence/maintenance.rs:488` · `overlay-backend/src/persistence/maintenance.rs:518`

В maintenance.rs:476–480 и 594–598 одинаковы открытие файла, тип i64 и обработка ошибки. Фиксированное имя notes в двух вызовах count\_of сохраняет проверки до ремонта и после него на 488 и 518. Обе функции доступны только тестам.

### 17.38 · Архив и палитра повторяют проверку индекса в модели Slint

**7 − 2 = 5** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/aux_windows/help_palette.rs:203–209`

\`archive.rs:982–988\` и \`help\_palette.rs:203–209\` различаются только типом элемента. Общая функция с параметром \`ModelRc&lt;T&gt;\` применяет ту же проверку отрицательного индекса и ту же \`row\_data\` для верхней границы. Это замена только внутренней функции, а Slint/QML продолжат передавать индексы через прежние callbacks. Цена — новая сигнатура и одна замена вызова.

### 18.23 · Одинаковое определение серверов, оставшихся после смены контекста

**6 − 1 = 5** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_local_ai.rs:1132–1137`

Предикат в settings\_local\_ai.rs:1132–1137 совпадает с backend local\_ai.rs:1606–1610 для каждого исхода, включая RolledBack и FallbackStarted. Встроенный helper уже используется в settings\_local\_ai.rs:2987. Здесь решается сохранение процессов, поэтому проверки успеха применения выбора в 1153 и в других обработчиках остаются самостоятельными.

### 19.40 · Одинаковое условие обновления Codex повторено трижды

**15 − 10 = 5** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_controller.rs:199–207` · `slint-experiment/src/bin/overlay_host/settings_controller.rs:697–702`

У всех трёх вызовов одно условие: платформа, Codex в тексте или снимках и отсутствие активного входа (settings\_controller.rs:130–138,199–207,697–702). Оригинал 130–138 можно вынести в общий приватный помощник. Передавать уже взятый снимок и проверяемый флаг, особенно на смене языка после invalidate\_codex\_snapshot\_ui:664. В отделённой службе 489d2db3 вызывается адаптер ai\_preferences, это другой вход, в снимке его нет.

### 22.03 · Два тела закрытия меню различаются возвратом фокуса

**6 − 1 = 5** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/bar_tray.rs:243` · `slint-experiment/src/bin/overlay_host/bar_tray.rs:250–254`

Оба варианта сначала сбрасывают focus\_armed, затем скрывают окно. У общего вызова из overlay\_host\_windows.rs:5123–5152 оба действия нужны и вне Windows. Сохранить тело bar\_tray.rs:244–248, перенести #\[cfg(windows)\] на вызов return\_focus. tray\_guard.rs:272–288 по-прежнему находит закрытие перед действием и возврат фокуса.

### 24.14 · Одинаковая политика показа stealth разнесена по платформам

**6 − 1 = 5** · Упростить · низкий риск.

`slint-experiment/src/win32.rs:1192–1197`

Функции совпадают по типу входа и правилу wanted &amp;&amp; applied.is\_ok. В обеих ветках результат уже вычислен платформенным адаптером (window\_lifecycle.rs:143–163), сам помощник не обращается к ОС. Перенести Windows-реализацию 401–412 в общий win32.rs, подключить её напрямую из Windows-теста 1009–1017. Путь публичного имени win32::presentable\_stealth сохраняется, как и фактические проверки WDA, Hyprland и недоступности на macOS.

### 26.12 · Подтверждения перезапуска и выхода имеют одинаковую разметку

**21 − 16 = 5** · Упростить · низкий риск.

`slint-experiment/ui/overlay_bar.slint:1096–1116`

Оба HorizontalLayout имеют одинаковый интервал, шрифт и стиль двух кнопок (overlay\_bar.slint:1041–1061,1096–1116). Входы общего компонента: вопрос, цвет подтверждения и два callback. В обеих раскладках оставить собственные if, а Rust-флаги и таймауты сохранить отдельно. Цена включает тело обёртки и две точки вызова.

### 04.32 · Одинаковый обход каталогов и проверка возраста для двух ограничений записи

**18 − 14 = 4** · Упростить · средний риск.

`overlay-backend/src/recorder.rs:625–634` · `overlay-backend/src/recorder.rs:646–653`

В recorder.rs:510–518 и 625–634 одинаковы чтение каталога, проверка is\_dir и пропуск записей без mtime. Проверка min\_age и будущих дат тоже одинакова (525–532,646–653). Вынести обход и проверку возраста, считать размеры только во втором проходе. Сортировку, учёт ошибок и отдельные свежие проходы из start (137–155) сохранить: после очистки по количеству старый список уже неприменим.

### 20.19 · Два окна независимо определяют результат записи системного звука

**20 − 16 = 4** · Упростить · средний риск.

`slint-experiment/src/bin/overlay_host/wizard.rs:353–359` · `slint-experiment/src/bin/overlay_host/wizard.rs:361–364` · `slint-experiment/src/bin/overlay_host/wizard.rs:366–374`

Часть с результатом можно вынести из diagnostics.rs:900–921. Устройство и язык передаются в общий помощник, журнал можно оставить с исходными метками через обработчик ошибки. В обоих окнах сначала выполняется тот же бэкенд, затем строгий порог &gt; −60 и одинаковый текст. Порядок других проверок и доставка через слабые ссылки остаются у вызывающих. Строки сообщения 360 и 365 исключены из диапазонов по условию запроса. В e891082c и b780a6fd путь Mac уже отдельный (wizard.rs:542–567).

### 04.31 · Второй конструктор тестового фрагмента отличается только нулевым временем

**5 − 1 = 4** · Упростить · низкий риск.

`overlay-backend/src/recorder.rs:795–799`

chunk и chunk\_ts в recorder.rs:794–808 одинаково присваивают source и копируют samples, разница только в значении timestamp\_ms. Делегирование с нулём сохраняет оба способа вызова и тот же вход тестов без временной метки.

### 09.17 · Проверка размера и отправка части сводки собирают одинаковый запрос

**10 − 6 = 4** · Упростить · низкий риск.

`overlay-backend/src/runtime.rs:914–923`

Обе сборки создают \[system, user\] из partial\_summary\_prompt с теми же языком и нумерацией и из неизменённого source. Вынести в функцию сборку runtime.rs:634–647 с параметрами is\_ru, номер, total и String. В проверке передавать текущий total каждой итерации и source по текущему индексу, в отправке брать итоговый total и source после дробления (runtime.rs:631–647,903–931). Самостоятельные проверка бюджета и отправка сохраняются.

### 15.38 · Загрузчик обновления ещё раз форматирует хеш в шестнадцатеричный текст

**5 − 1 = 4** · Упростить · низкий риск.

`overlay-backend/src/update.rs:242–246`

src/download.rs:112–118 кодирует каждый u8 тем же форматом {b:02x} и в том же порядке. Переиспользовать только crate::download::hex для результата finalize. Порядок сверки, регистр ожидаемой строки, сообщения об ошибках и запись в src/update.rs:238–264 сохраняются.

### 24.15 · Дублируется чтение буфера обмена для Linux и macOS

**5 − 1 = 4** · Упростить · низкий риск.

`slint-experiment/src/win32.rs:1488` · `slint-experiment/src/win32.rs:1492–1495`

Обе ветки возвращают native::clipboard::read\_text() с Option&lt;String&gt;. native/mod.rs:10–16 всё равно выбирает платформенный модуль. Объединить только предикаты cfg, как уже сделано для записи на win32.rs:1502–1510. Windows имеет своё тело, прочие non-Windows по-прежнему возвращают None. Нативный вызов буфера обмена и фильтрация не меняются.

### 27.25 · Размеры иконок навигации задаются повторно

**4 − 0 = 4** · Убрать без замены · низкий риск.

`slint-experiment/ui/settings_controls.slint:319–321` · `slint-experiment/ui/settings_panel.slint:847`

Тот же IconSlot по умолчанию даёт 15/16/26 (settings\_controls.slint:8–16). В NavItem совпадают все три значения, grip сохраняет своё 13×13 (settings\_panel.slint:843–847). Ни размеры другого IconSlot, ни размеры области NavItem на 299 не меняются.

### 37.01 · Две одинаковые реализации начала перетаскивания окна Gate 0A

**9 − 6 = 3** · Упростить · средний риск.

`experiments/macos-gate0a/ui/gate0a.slint:177–185`

У окон разные цели перетаскивания. В src/main.rs:53–60 Gate 0A цель уже выбирается отдельным обработчиком каждого окна. Обе области используют одинаковый курсор и событие левой кнопки на down (gate0a.slint:98–106, 177–185). Можно перенести первую область в общий компонент, сохранить обе привязки, геометрию, порядок и идентификаторы drag-area. build.rs:2–5 собирает Slint с возможным debug info, Cargo.toml:7–8 даёт ui-mcp. В проверенных сценариях Gate 0A запроса по имени типа этой области не нашёл.

### 05.14 · Ключ вопроса второй раз реализует свёртку пробелов

**4 − 1 = 3** · Упростить · низкий риск.

`overlay-backend/src/memory/candidates.rs:138–141`

В overlay-backend/src/text.rs:7–9 то же разбиение по пробельным символам Unicode и соединение через один пробел. В candidates.rs:137–142 достаточно crate::text::collapse\_ws(s).to\_lowercase(). Порядок операций для сравнения на 67 тот же.

### 05.37 · Дважды описано одинаковое открытие дискового соединения с SQLite

**5 − 2 = 3** · Упростить · низкий риск.

`overlay-backend/src/persistence/sqlite_store.rs:41` · `overlay-backend/src/persistence/sqlite_store.rs:48–51`

maintenance.rs:114–121 в том же порядке открывает файл, включает WAL, внешние ключи и ожидание 2000 мс. Совпадают даже подписи ошибок. Дать open\_main видимость pub(super) и вызвать из sqlite\_store.rs:41 после проверки каталога. Ветку резервирования и миграций на 52–67 не переносить в ремонт. Открытие в памяти на 72–77 отличается.

### 08.21 · У веб-поиска и чтения страницы один и тот же цикл ограничения тела

**8 − 5 = 3** · Упростить · низкий риск.

`overlay-backend/src/ai/tools.rs:380–387`

В обоих случаях после проверки ответа нужен тот же префикс PAGE\_BYTES, включая EOF ниже лимита, последнюю порцию впритык и ошибку чтения до лимита (tools.rs:247–259,366–388). Сохранить ограниченное копирование из 251–258 в общем читателе, вызывать после проверок у обоих потребителей; проверка типа, обработка содержимого и политика адресов остаются у вызывающих путей. Та же копия в master tools.rs:251–258,380–387 и ветке 489d2db3.

### 12.30 · Завершение обеих YAML-правок повторяет обработку переводов строк

**8 − 5 = 3** · Упростить · низкий риск.

`overlay-backend/src/hermes_install.rs:411–418`

В finish\_api и finish одинаково добавляется недостающий LF, затем при исходном CRLF восстанавливается этот стиль (overlay-backend/src/hermes\_install.rs:410-418,623-631). Сохранить общий алгоритм из finish и обе обёртки, сохранив возвращаемый ключ в ApiEdit::Updated. Вызовы на строках 233,270,406,534,588,619 сохраняются.

### 18.03 · Обработчик входа Codex трижды очищает одни поля

**8 − 5 = 3** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_ai.rs:1253–1256` · `slint-experiment/src/bin/overlay_host/settings_ai.rs:1264–1267`

Промежуточное AwaitingUser в settings\_ai.rs:1225–1236 должно оставлять код. В трёх терминальных ветках совпадают четыре сеттера, а локализация, проверка поколения и обновление аккаунта остаются на прежних местах. Вынести 1243–1246 и вызвать из каждой терминальной ветки. Статический порог codex\_copy\_guard.rs:67–76 останется выполнен, число буквальных очисток сократится с восьми до шести.

### 18.21 · Предикат автоматического раскрытия адреса сервера повторяется

**7 − 4 = 3** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_local_ai.rs:2095–2101`

Смысл ручного раскрытия защищает отдельное условие get\_local\_connect\_auto в settings\_local\_ai.rs:2093, которое нельзя переносить внутрь общего предиката. Только три условия в 2095–2101 совпадают с 2492–2496, включая проверку точной модели найденного сервера, а список читается заново в каждом месте.

### 19.41 · Один механизм создания и открытия папки повторён для данных и записей

**7 − 4 = 3** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_controller.rs:1146–1152`

Сохранить реализацию settings\_controller.rs:1127–1133 в функции от &amp;Path с тем же порядком create\_dir\_all и системного открытия для трёх платформ. Два определения каталога и разные сообщения об ошибках (1123–1135,1144–1154) остаются у вызывающих. Две границы функции и два вызова дают четыре добавляемые строки.

### 22.15 · Сохранение и копирование дважды собирают текст отмеченных блоков

**12 − 9 = 3** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/tile_copy.rs:454–458` · `slint-experiment/src/bin/overlay_host/tile_copy.rs:531–537`

Оба callback уже используют один и тот же VecModel и join\_marked\_text. Общий выборщик из семи строк возвращает String из capture\_text для одной отметки и прежний join\_marked\_text для остальных, включая ноль. Два вызова заменяют ветки. Сохранить то, что копирование передаёт исходный буфер, а сохранение обрезает края в approved\_note\_text:332–334 и очищает отметки после вызова. Slint и QML подтверждают эти действия теми же callback.

### 35.18 · Частные правила target и журнала повторяют общие glob-паттерны

**3 − 0 = 3** · Убрать без замены · низкий риск.

`.gitignore:16` · `.gitignore:18` · `.gitignore:21`

Корневые target/ и \*.log без начального пути уже совпадают с обоими каталогами target и логом Slint (.gitignore:3,13). В этом файле нет отрицания, расположенного между правилами или после них, которое меняло бы итог для этих путей. Исключения для verify\*.png и Cargo.lock самостоятельны (17,22).

### 21.30 · F6 повторяет подготовку MLX и запись результата F3

**32 − 30 = 2** · Упростить · средний риск.

`slint-experiment/src/bin/overlay_host/tile_ask.rs:192–208` · `slint-experiment/src/bin/overlay_host/tile_ask.rs:211–225`

Код идентичен tile\_ask.rs:123–139,141–155. Вызовы backend и until\_session\_changes оставить раздельными. Результаты имеют одинаковые нужные поля (runtime.rs:1182–1188,1486–1490). Сокращение требует обновить два теста подсчёта вхождений, mlx\_lifecycle\_guard.rs:17 и linux\_platform.rs:65–73. Учтены вызовы, отдельная проверка F9 и проверки MLX и номера встречи для обеих веток. Экономия мала.

### 27.24 · Плашка объёма и шкала прогресса MLX скопированы для Vision

**18 − 16 = 2** · Упростить · средний риск.

`slint-experiment/ui/settings_panel.slint:3591–3608`

Подпись и progress у обеих ролей совпадают на settings\_panel.slint:2703–2720 и 3591–3608. Общий блок может принимать done, total, progress и создаваться только при busy, сохранив интервал Metrics.space-sm. macos\_settings\_guard.rs:450–451 сейчас требует две буквальные реализации ширины. Перенести проверку на общую формулу и обе привязки роли, сохранив гарантии и раздельные state/Cancel.

### 07.38 · Упрощённая проверка наличия базовой модели копирует две проверки файлов

**3 − 1 = 2** · Упростить · низкий риск.

`overlay-backend/src/local_ai/model_state.rs:313–315`

В model\_state.rs:119–127 уже собраны те же пути и проверки. Выражение fallback\_model\_present(root) \|\| legacy\_model\_present(root) сохраняет проверку 12B первой и обе длины 4B через local\_ai.rs:3486–3488. Сохраняется сама публичная функция, нужная settings\_local\_ai.rs:280 и форку 489d2db3, local\_ai\_rpc.rs:191.

### 07.39 · Дважды создаётся одинаковая тестовая запись релиза

**4 − 2 = 2** · Упростить · низкий риск.

`overlay-backend/src/local_ai/tests.rs:2124–2127`

Замыкания tests.rs:2090–2093 и 2124–2127 ничего не захватывают, работают с одним GhRelease и вызывают asset на 13–19 в том же порядке. Вынести первое в общую функцию release без cfg. У неё две дополнительные строки для внешнего блока. Сами сценарии 2094–2118 и 2121–2158, включая ограничение Windows, оставить.

### 15.04 · Два одинаковых объявления tempfile

**2 − 0 = 2** · Убрать без замены · низкий риск.

`overlay-backend/Cargo.toml:150–151`

Обе записи дословно tempfile = "3", обычная зависимость общая для всех целей. Ею пользуются production-код src/paths.rs:121 и тесты src/paths.rs:227. Удаление повторной dev-записи оставляет ту же версию и те же возможности Cargo в обоих случаях.

### 26.07 · Два размера кнопки закрытия карточки повторяют значения компонента

**2 − 0 = 2** · Убрать без замены · низкий риск.

`slint-experiment/ui/tile.slint:677–678`

В tile.slint:676–680 используется общий CloseButton. В controls.slint:21–26,32–34,44–45 его значения по умолчанию дают те же 30×30 и 16×16. Сохраняются callback, область нажатия и роль. CloseButton во всплывающем определении на 1048–1053 сохраняет отличающиеся размеры.

### 04.02 · Две реализации сохранения с временным файлом и ограничением размера каталога

**9 − 8 = 1** · Упростить · средний риск.

`overlay-backend/src/conspect.rs:374–382`

В conspect.rs:191–201,372–382 одинаковы права каталога и временного файла, имена .tmp, замена и последующая очистка по расширению. Вынести запись байтов и очистку. Сохранить проверку stem и ensure\_private\_dir до сериализации JSON, передачу текста как bytes и отдельную политику .bak (conspect.rs:454–502). Это сохраняет порядок при отказе прав или rename и отдельные каталоги форматов.

### 07.47 · После проверки основной модели повторяется одно правило выбора запасной

**7 − 6 = 1** · Упростить · средний риск.

`overlay-backend/src/local_ai/model_state.rs:162–168`

Сохранить раздельную проверку 26B на model\_state.rs:156–158 и проверку запрошенной 4B либо 12B на 159–161. Вынести только общий запас из 143–149 с вызовом из обеих функций. Порядок прежний, сначала 12B, затем 4B, при отсутствии обеих остаётся 12B. Повторный вызов effective\_managed\_model для отвергнутой 26B недопустим. Учтены выделение функции и оба вызова.

### 12.06 · Мост повторяет операцию выбора профиля

**4 − 3 = 1** · Упростить · низкий риск.

`overlay-backend/src/bridge.rs:552–555`

После upsert то же имя гарантированно есть под той же блокировкой. Поиск первого совпадения сохраняет порядок даже при повторяющихся именах. overlay-backend/src/config.rs:572-578 выполнит обе операции, которые сейчас повторены. Создание пустого профиля в add\_profile имеет другую семантику и не подходит. В e891082c overlay-backend/src/bridge.rs:519-541 уже использует select\_profile с индексом из upsert.

### 19.42 · Формат размера загрузки MLX продублирован из STT

**3 − 2 = 1** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_mlx.rs:66–68`

Форматтер STT в settings\_stt.rs:100–102 уже делает то же преобразование u64, деление и округление. Можно сохранить его тело, расширить видимость в родительском модуле и импортировать для MLX. Оба модуля компилируются в общем хосте, платформенные условия показа остаются. Тестовые числа и вызовы, ожидаемые macos\_settings\_guard.rs:452–453, сохраняются.

### 22.16 · Выбор диапазона UTF-8 повторён в заметках из ответа и расшифровки

**9 − 8 = 1** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/aux_windows/transcript.rs:200–204` · `slint-experiment/src/bin/overlay_host/tile_copy.rs:500–503`

И выделение ответа, и выделение строки расшифровки сортируют те же два i32, заменяют отрицательное значение на ноль и обрезают по char\_boundary. omarchy-plugin/tile/SelectableText.qml:18–36,94–96 преобразует UTF-16 позиции в байты, но общая защита по границам UTF-8 остаётся необходимой. Вынести только получение trim-среза в шесть строк и добавить два вызова. Проверки пустого результата, выбор исходной строки и обновление моделей оставить на местах.

### 22.25 · Обычный показ и запасной показ дважды выбирают координаты

**21 − 20 = 1** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/window_lifecycle.rs:352–363` · `slint-experiment/src/bin/overlay_host/window_lifecycle.rs:395–403`

При одинаковых размерах оба участка выбирают сохранённую видимую позицию, иначе монитор с отступом 8, иначе (100,100). Разница в размере (прочитанные w\_px/h\_px или 460/360) и в операциях над окном. Общий помощник возвращает только координаты. Ветка fallback остаётся за проверками is\_visible и global\_stealth. Сохранить отдельные вызовы позиционирования для Windows/macOS, а также учесть текстовые проверки native\_macos\_window\_guard.rs:69–73, которым подходят существующие имена sx/sy в основной ветке и cx/cy в fallback.

### 23.06 · Одна инструкция при отказе MLX записана дважды

**6 − 5 = 1** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/mlx_lifecycle.rs:189–194`

Обе языковые строки совпадают с mlx\_lifecycle.rs:142–146. Достаточно одного помощника с возвратом статической строки, её преобразуют в String только для TileSpec. В оценке сигнатура, завершение функции и оба применения. Сохранить снятие занятости :149 и создание отдельного окна с монитором и защитой :170–203.

### 23.10 · Восстановление задаёт схему напрямую поверх готового адаптера

**4 − 3 = 1** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/recovery.rs:28–29` · `slint-experiment/src/bin/overlay_host/recovery.rs:216–217`

Готовая функция window\_lifecycle.rs:531–533 устанавливает ту же глобальную тему с тем же ограничением, её вызывает и реестр :691–693. В recovery.rs:28–30 заменить импорты clamp\_scheme и ui, новый вызов использовать в :216–217. Чистая экономия одна строка.

### 26.15 · Сброс dragging продублирован перед двумя исходами mouse-up

**1 − 0 = 1** · Убрать без замены · низкий риск.

`slint-experiment/ui/capture_overlay.slint:185`

rx/ry/rw/rh зависят только от координат (capture\_overlay.slint:43–47), а обе ветви up сбрасывают dragging перед callback. Перенести один сброс после раннего return. Тест rc3\_regression\_guard.rs:39–44 проверяет порядок stray-up и порог, оба сохраняются. Существующие сбросы при cancel и правом клике нужны.

### 27.22 · Строки прогресса Piper и списка компонентов повторяют одни и те же этапы

**8 − 7 = 1** · Упростить · низкий риск.

`slint-experiment/ui/settings_panel.slint:2096–2103`

Фазы 1–7 и 9 совпадают в settings\_panel.slint:1481–1488 и 2096–2103. Общая функция принимает phase, label и текст ошибки. Список компонентов продолжает обрабатывать OCR 10–14 до вызова функции, TTS скрывает фазу 0, разные fallback остаются. QML использует собственные функции и IPC не меняется.

### 30.08 · Повтор проверки индекса в привязке выпадающего списка

**4 − 3 = 1** · Упростить · низкий риск.

`omarchy-plugin/settings/controls/SettingsComboBox.qml:19` · `omarchy-plugin/settings/controls/SettingsComboBox.qml:24–26`

SettingsComboBox.qml:18–26 назначает строковые индексы, поэтому одинаковые подписи различимы и недопустимый индекс даёт пустое значение. После onChanged требуется заново поставить привязку. Начальная и восстановленная привязки могут читать одно вычисляемое свойство. Порядок selected и восстановления сохраняется.

### 32.02 · Установка позиции и отправка геометрии повторены в двух операциях

**2 − 1 = 1** · Упростить · низкий риск.

`slint-experiment/src/remote_ui/mod.rs:511–512`

Сократить только прямую запись и отправку в native\_move до adapter.set\_position(PhysicalPosition::new(x, y).into()). WindowAdapter уже подключён в mod.rs:22, его реализация:446–450 сохраняет физические координаты и отправляет одну геометрию. В native\_resize\_move:520–524 уже переиспользуется native\_move после записи размера. Строка 524 не дубль. Ошибка при неизвестном окне сохраняется для native/remote/window.rs:44–56.

## Лишние и устаревшие комментарии (104) · 636 стр.

### 16.01 · Карты прежних этапов разбиения модуля указывают на старые файлы

**73 − 5 = 68** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host_windows.rs:59–66` · `slint-experiment/src/bin/overlay_host_windows.rs:96–102` · `slint-experiment/src/bin/overlay_host_windows.rs:116–119` · `slint-experiment/src/bin/overlay_host_windows.rs:130–148` · `slint-experiment/src/bin/overlay_host_windows.rs:167–177` · `slint-experiment/src/bin/overlay_host_windows.rs:226–242` · `slint-experiment/src/bin/overlay_host_windows.rs:348–354`

Карты отражают промежуточную раскладку. \`hotkey\_diag\_row\` уже в hotkeys.rs:50, \`active\_stack\_label\` в status\_copy.rs:23, \`open\_settings\` в settings\_controller.rs:105. Запуск голосового запроса, маршруты и открытие тайла теперь в tile\_ptt.rs:85, tile\_routes.rs:89 и tile\_window.rs:278. Сохранить пояснение об общих импортах, скрытии окна захвата до первого кадра (2690–2742) и разделении запуска запроса и записи потока.

### 18.01 · Описание переноса ИИ устарело после изменения контроллера

**44 − 3 = 41** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_ai.rs:1–33` · `slint-experiment/src/bin/overlay_host/settings_ai.rs:39–42` · `slint-experiment/src/bin/overlay_host/settings_ai.rs:629–635`

Историю переноса можно было бы оставить ради границ модуля, но она ошибается в трёх проверяемых деталях. Импорт явный в settings\_ai.rs:43–46, обработчик получает и использует overlay\_weak в 636–644, 710–713, установку и обновления контроллер подключает отдельно в settings\_controller.rs:572–574, 1512–1513. Сохранить назначение и оговорку о приватности из 35–37. В ветке cshinoha 489d2db3 свой контроллер поверх IPC и AiSettings (external/489d2db3/slint-experiment/src/bin/overlay\_host/settings\_ai.rs:1–5, 896–900). В 00fcf5c9 у wire\_ai\_settings тоже три аргумента (одноимённый файл:797–801). Старое описание двух аргументов не описывает ни один из этих путей.

### 16.32 · Комментарии о кнопках, лимитах и режиме блокировки расходятся с обработчиками

**45 − 10 = 35** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host_windows.rs:2067–2069` · `slint-experiment/src/bin/overlay_host_windows.rs:2262–2264` · `slint-experiment/src/bin/overlay_host_windows.rs:2288–2292` · `slint-experiment/src/bin/overlay_host_windows.rs:3122–3124` · `slint-experiment/src/bin/overlay_host_windows.rs:3444–3447` · `slint-experiment/src/bin/overlay_host_windows.rs:4030–4031` · `slint-experiment/src/bin/overlay_host_windows.rs:4060–4065` · `slint-experiment/src/bin/overlay_host_windows.rs:4489–4491` · `slint-experiment/src/bin/overlay_host_windows.rs:5013–5022` · `slint-experiment/src/bin/overlay_host_windows.rs:5365–5370`

Автоответы обрабатываются потоком на 2577–2592, но готовым ответам по-прежнему нужно заполнение истории на 2293–2394. \`session:stopped\` не проверяет pin (tile\_controller.rs:1129–1179), голос использует настроенный STT (tile\_ptt.rs:274,306), «закрыть все» зависит от open-tiles (overlay\_bar.slint:973), предел равен 10 (slint\_session.rs:1116). Меню явно выбирает глубокий режим (4365–4377), а реальный Start вызывает 1841. Для замены сохранить назначение защиты чужого сервера, необходимость подтверждённой готовности, причину отсутствия стартовой пробы на macOS и переменную opt-out. Строки 5365–5370 описывают другие функции.

### 19.30 · Введение описывает устаревший этап переноса контроллера

**36 − 3 = 33** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_controller.rs:1–29` · `slint-experiment/src/bin/overlay_host/settings_controller.rs:40–46`

Перечень переноса и обещание сузить glob устарели. Импорты уже явные (settings\_controller.rs:54–75), входы находятся в overlay\_host.rs:25–26 и overlay\_host\_windows.rs:3999. Достаточно карты обязанностей, с разделением полного и серверного импорта. Требования к сокрытию данных в 31–38 нужно сохранить.

### 19.33 · Описание серверного импорта отрицает использование панели

**36 − 3 = 33** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_import_export.rs:1–28` · `slint-experiment/src/bin/overlay_host/settings_import_export.rs:40–47`

Сигнатура уже принимает overlay\_weak (settings\_import\_export.rs:48–52), после применения обновляется индикатор блокировки панели (179–180). Оставить краткое описание двух шагов, времени жизни ожидающего импорта и отличия от полного. Правила отображения ключей и адресов в 30–34 сохраняются. В 0.39 и 0.41 параметр уже есть.

### 21.38 · Описание старого разделения файлов даёт неверные адреса обработчиков

**32 − 5 = 27** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/tile_controller.rs:2–7` · `slint-experiment/src/bin/overlay_host/tile_controller.rs:20–22` · `slint-experiment/src/bin/overlay_host/tile_controller.rs:27–34` · `slint-experiment/src/bin/overlay_host/tile_controller.rs:36–45` · `slint-experiment/src/bin/overlay_host/tile_controller.rs:51–55`

Историческая схема противоречит импорту tile\_controller.rs:56–60. Актуальное разделение видно в tile\_ask.rs:14–34, tile\_ptt.rs:85, tile\_followup.rs:399, tile\_routes.rs:19 и tile\_cost.rs:13. Вместо release\_mic используется MicGuard (overlay\_host\_windows.rs:442). Достаточно краткой карты с объяснением независимого голосового потока. Сохранить защиту ошибок и пояснение про историю.

### 18.17 · Вводные комментарии об извлечении установщика описывают старое устройство

**26 − 2 = 24** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_local_ai.rs:1–16` · `slint-experiment/src/bin/overlay_host/settings_local_ai.rs:27–29` · `slint-experiment/src/bin/overlay_host/settings_local_ai.rs:123–129`

settings\_local\_ai.rs описывает механический перенос двух обработчиков, хотя в 142, 590, 660, 1003, 1227, 1337, 1513 уже подключены другие действия. active\_stack\_label объявлен в status\_copy.rs:23. Сохранить короткое назначение, полезную привязку diag! к области макроса (overlay\_host\_windows.rs:28, 345) и оговорки о проверке перед запуском из 18–25. Сведения о старой раскладке аргументов можно убрать.

### 16.08 · Подсказки разработчику описывают прежние кнопки и способ показа ошибок

**24 − 2 = 22** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host_windows.rs:1559–1564` · `slint-experiment/src/bin/overlay_host_windows.rs:1705–1709` · `slint-experiment/src/bin/overlay_host_windows.rs:2211–2212` · `slint-experiment/src/bin/overlay_host_windows.rs:2647–2649` · `slint-experiment/src/bin/overlay_host_windows.rs:2651` · `slint-experiment/src/bin/overlay_host_windows.rs:2749–2755`

У системной кнопки осталась проверка уровня, у микрофонной на 1525–1556 отдельное отключение подачи звука. 1843–1865 уже показывают ошибку старта на панели. Старая ссылка на место ручного открытия тайла и описания удалённых кнопок не задают требований. Оставить отдельное объяснение общего потока на 1592–1595 и срока жизни hotkey manager на 2756–2758.

### 19.31 · История переноса повторяет вызовы обработчиков и неверно описывает установщик

**23 − 2 = 21** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_controller.rs:548–552` · `slint-experiment/src/bin/overlay_host/settings_controller.rs:558–559` · `slint-experiment/src/bin/overlay_host/settings_controller.rs:567–568` · `slint-experiment/src/bin/overlay_host/settings_controller.rs:570` · `slint-experiment/src/bin/overlay_host/settings_controller.rs:749–752` · `slint-experiment/src/bin/overlay_host/settings_controller.rs:874–879` · `slint-experiment/src/bin/overlay_host/settings_controller.rs:1508–1509` · `slint-experiment/src/bin/overlay_host/settings_controller.rs:1511`

Вызовы wire\_local\_ai:572 и wire\_updates:1513 опровергают обещание оставить установщик и обновления в open\_settings. Остальные комментарии повторяют одноимённые обработчики. Сокращение должно сохранить принцип проверки загрузок в 569 и 1510 и явную границу полного и серверного импорта.

### 09.25 · Описание рабочего runtime говорит о действующем адаптере Tauri

**17 − 4 = 13** · Упростить · низкий риск.

`overlay-backend/src/runtime.rs:3–7` · `overlay-backend/src/runtime.rs:24–28` · `overlay-backend/src/runtime.rs:1418–1424`

История переноса верна (128e13ba удаляет Tauri/React), а утверждение о действующем TauriEvents устарело. F3 строит снимок и вызывает backend из tile\_ask.rs:61–89,119–154, там же применяет результат под блокировкой перед cost:update. Backend порождает TileKind::Ai (runtime.rs:1425–1442). Этого достаточно для актуального описания вместо действующего shim и обещанной серой плитки.

### 27.27 · Вводный перечень вкладок выдаёт действующий индекс TTS за пустой

**15 − 2 = 13** · Упростить · низкий риск.

`slint-experiment/ui/settings_panel.slint:3–17`

settings\_panel.slint:3–17 называет 5 пустым, а TTS использует 5 в навигации, содержимом и таблице имён (907–909,1423,4536). Сохранить объяснение непоследовательных ID и сослаться на таблицу. Генерация и начальный active-tab не зависят от комментария.

### 25.24 · Описание replay\_backend ссылается на удалённого владельца реализации

**15 − 3 = 12** · Упростить · низкий риск.

`slint-experiment/src/replay_backend.rs:3–17`

История объясняет создание демо, но указанный источник Tauri в снимке отсутствует. Действующий JSONL-слой перечисляет файлы через backend sessions\_dir и проверяет границу пути и размер (replay\_backend.rs:31–48,73–94). Продуктовый архив использует Store и SQLite (aux\_windows/archive.rs:129–137,180–186). Первую строку о назначении демо можно сохранить, длинную ссылку на прежний источник заменить кратким описанием текущей зависимости.

### 17.18 · Документация фасада перечисляет только прежние окна и гарантирует скрытие без условий

**14 − 4 = 10** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/aux_windows.rs:1–9` · `slint-experiment/src/bin/overlay_host/aux_windows.rs:11–15`

Фасад объявляет архив и расшифровку на \`aux\_windows.rs:38–51\`, а общий host подключается из \`overlay\_host.rs:25–26\`. \`window\_lifecycle.rs:333–345,370–378\` показывает, что применение скрытия зависит от режима и платформы, а декорации — от получения системного окна. Четырёх строк хватает на назначение фасада, ограниченную гарантию показа и границу данных палитры. Переэкспорты и примечание об области видимости макроса сохраняются.

### 22.24 · Описание Vision сохранило прежние ограничения endpoint и диалога

**16 − 6 = 10** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/vision_capture.rs:546–554` · `slint-experiment/src/bin/overlay_host/vision_capture.rs:838–842` · `slint-experiment/src/bin/overlay_host/vision_capture.rs:994–995`

vision\_tile\_copy с 555 только выдаёт подписи. Документация про кадр относится к launch\_vision\_for\_bgra:612, а эпизод с пропавшим OCR нужен для ветки 843–853. Для VLM ep=None с ожидаемым MLX разрешён при входе (216–224), затем endpoint получается на 909–918. Плитка создаёт настоящий convo\_id на 648–660, sink использует его на 1000. Сохранить объяснение независимого потока, убрать утверждение про -1.

### 15.11 · Описание глубокой блокировки осталось от последовательных нажатий

**15 − 6 = 9** · Упростить · низкий риск.

`overlay-backend/src/deep_lock.rs:3–14` · `overlay-backend/src/deep_lock.rs:16` · `overlay-backend/src/deep_lock.rs:59–60`

Выбор Deep из обычного режима разрешён в src/deep\_lock.rs:114–139. Slint передаёт выбранный пункт (overlay\_host\_windows.rs:4363–4379), как и служба 489d2db3 (local\_ai\_rpc.rs:411–424). Заменить последовательность кликов описанием выбора режима, сохранив управление только своими движками, подтверждение готовности и сохранение блокировки при ошибке. В строке 16 назвать сохраняемый режим явно.

### 06.29 · Документация приписывает taskkill проверки владельца порта

**12 − 4 = 8** · Упростить · низкий риск.

`overlay-backend/src/local_ai.rs:1278–1289`

Сведения о владельце, поиске слушателя через netstat и причине освобождения порта нужны в документации stop\_listener\_on\_port (overlay-backend/src/local\_ai.rs:1329-1385). Сейчас rustdoc прикрепляет их к kill\_pid\_tree, который только выполняет taskkill для уже переданного PID и возвращает успех команды (1290-1295). Заменить на одну строку над kill\_pid\_tree и три строки про владельца, старый сервер и результат над остановкой порта. Старый пример с wait\_ready для установки llama устарел после строгой проверки (829-840).

### 16.02 · Инструкция по захвату микрофона требует вызвать отсутствующую функцию

**8 − 0 = 8** · Убрать без замены · низкий риск.

`slint-experiment/src/bin/overlay_host_windows.rs:413–420`

Указанный контракт устарел: try\_acquire\_mic на 442–446 возвращает Option&lt;MicGuard&gt;, а Drop на 431–434 освобождает ресурс. Точный порядок освобождения до STT уже записан на 437–441 и соблюдён в PTT на 3197. Остаётся описание назначения общей блокировки на 407–412.

### 17.15 · Комментарии обещают атомарное удаление и неверно описывают вспомогательные функции

**11 − 3 = 8** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/aux_windows/archive.rs:379–381` · `slint-experiment/src/bin/overlay_host/aux_windows/archive.rs:963–964` · `slint-experiment/src/bin/overlay_host/aux_windows/archive.rs:1059` · `slint-experiment/src/bin/overlay_host/aux_windows/archive.rs:1062–1064` · `slint-experiment/src/bin/overlay_host/aux_windows/archive.rs:1208–1209`

Заменить ложную атомарность кратким правилом повтора: \`session\_admin.rs:49–72,92–99\` удаляет файлы раздельно и сохраняет строку при отказе удаления файлов. Перестроение реально происходит за модалкой на \`archive.rs:366–370\`, описание индекса стоит у \`show\_notice\`, а запись каталогов читается на 95 и 139. Совпадение FTS по ответу не подтверждает источник для сводки. Две строки замены для поведения удаления и одна для двух снимков сохраняют сведения о порядке, цене обхода и причине оставить собственное окно подтверждения.

### 20.26 · Комментарий отправляет разработчика в давно перенесённые обработчики

**9 − 1 = 8** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/diagnostics.rs:13–18` · `slint-experiment/src/bin/overlay_host/diagnostics.rs:730–732`

Пояснение нужны лишь в его актуальной части. Кнопки в diagnostics.rs:565–575, 736, захват в 871 и 901, вспомогательные функции в hotkeys.rs:50 и status\_copy.rs:23. Утверждения о старом файле и config-only для микрофона и системного звука ведут к неверному месту. Сохранить правила приватности и эффективного скрытия из 5–11 и 77–82, заменить конец фразы 728–729 одной строкой о проверке STT и записи аудио.

### 20.27 · Описание импорта после выделения STT и Vision уже неверно

**8 − 0 = 8** · Убрать без замены · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_stt.rs:22–25` · `slint-experiment/src/bin/overlay_host/settings_vision.rs:18–21`

Обе заметки обещают в будущем заменить импорт со звёздочкой, хотя в settings\_stt.rs:26 и settings\_vision.rs:22 уже импортируются три явных символа. Это касается и ветки 489d2db3, где settings\_vision.rs:19–23 сохраняет ту же устаревшую заметку при явном импорте. Описания тестов и ограничения видимых сообщений из предыдущих абзацев сохраняются.

### 28.05 · Два комментария расшифровки неверно объясняют ограничение списка

**12 − 4 = 8** · Упростить · низкий риск.

`slint-experiment/ui/transcript.slint:654–657` · `slint-experiment/ui/transcript.slint:660–664` · `slint-experiment/ui/transcript.slint:809–811`

ListView виртуализирует окно, а контроллер ограничивает модель 2000 строками для памяти и считает остаток (slint-experiment/src/bin/overlay\_host/aux\_windows/transcript.rs:454–462,1319–1357). Сохранить пояснение к ограничению и обрезке отдельной строки. Текст обрезанной видимой строки доступен для копирования. «Копировать всё» на 275–290 получает utts\_display на 1374/1411 и не включает реплики за пределом модели. Обещание полного экспорта в комментарии не сохранять.

### 23.32 · Заметка о тестировании сессии противоречит существующим тестам

**7 − 0 = 7** · Убрать без замены · низкий риск.

`slint-experiment/src/slint_session.rs:2553–2559`

Проверки :2567,2576,2609 создают конфигурацию через shared\_from. Зависимость от parking\_lot для этого не требуется. Тесты :2353–2462 уже охватывают передачу и запись звука. Полноценный запуск захвата требует подходящего устройства, но данная заметка описывает другую преграду.

### 26.19 · Инструкция про размеры от предыдущей вёрстки заголовка карточки

**7 − 0 = 7** · Убрать без замены · низкий риск.

`slint-experiment/ui/tile.slint:482–488`

tile.slint:500–511,528–533 и 676–679 используют 30×30 в заголовке. У общей кнопки эта геометрия подтверждается controls.slint:21–34. Исторический комментарий 482–488 относится к прежней вёрстке. Объяснение разделения событий перетаскивания в 407–416 остаётся.

### 09.23 · Документация подсветки плитки описывает удалённый React

**7 − 1 = 6** · Упростить · низкий риск.

`overlay-backend/src/events.rs:73–79`

В slint\_session.rs:1511–1524 поле передаёт причину автоплитки. overlay\_host\_windows.rs:2192–2209 читает первый элемент при выборе текста вопроса, метки и оттенка. Существующий комментарий обещает React-разметку, удалённую в 128e13ba, и ошибочно объявляет отсутствие потребителя Slint. Поле и значение пустого списка сохраняются.

### 21.42 · Устаревшее описание отрисовки при каждом фрагменте и неверная подпись обработчика

**7 − 1 = 6** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/tile_controller.rs:530–531` · `slint-experiment/src/bin/overlay_host/tile_controller.rs:697–701`

Изменение накопленного текста на каждой Delta (:830) не означает полную перерисовку. Ветка :832–845 ограничивает её, :879 вызывает отдельный потоковый разбор. На :703 обслуживаются автоматические карточки. Полезную часть о снятии блокировки перенести к обычному обработчику :812.

### 23.14 · Документация обещает создание плитки внутри вызова Slint

**9 − 3 = 6** · Упростить · низкий риск.

`slint-experiment/src/slint_events.rs:13–14` · `slint-experiment/src/slint_events.rs:56–62`

Обычные события действительно ставят работу в цикл окна (tile\_controller.rs:1165–1166). Создание карточки проходит через канал :1293–1317, который возвращает имя до создания. Таймер на overlay\_host\_windows.rs:2075,2112–2160 создаёт или переиспользует окно. Документации достаточно указать оба механизма и синхронный возврат имени.

### 03.09 · Устаревшее описание окна React и передачи размера через URL

**6 − 1 = 5** · Упростить · низкий риск.

`overlay-backend/src/config.rs:464–466` · `overlay-backend/src/config.rs:509–511`

Язык меняет Slint через select\_bundled\_translation, удалённый интерфейс тоже получает новый язык (settings\_controller.rs:642–654). Трей использует это поле (bar\_tray.rs:275), эту связь и оговорку о видимости в config.rs:467–468 сохранить. Для tile\_font\_size поле и значение 12 остаются частью JSON (config.rs:512–513,1348–1352), упоминание localStorage и параметра URL относится к выведенному из эксплуатации React/Tauri (UPGRADING.md:57–65).

### 03.10 · Описание миграций утверждает, что меняется только номер схемы

**5 − 0 = 5** · Убрать без замены · низкий риск.

`overlay-backend/src/config.rs:1569–1573`

Участок 1574–1577 действительно только повышает номер. Версионный переход уже выполнен перед ним и меняет stt\_gigaam\_gpu на macOS, если версия ниже 2 (config.rs:1565–1568,1617–1623). Причина перехода и следующий код штампа переживают удаление вводящего в заблуждение объяснения.

### 03.29 · Тест старого профиля путает компактный режим с видимостью

**7 − 2 = 5** · Упростить · низкий риск.

`overlay-backend/src/config/tests.rs:1915–1917` · `overlay-backend/src/config/tests.rs:1919` · `overlay-backend/src/config/tests.rs:1929–1931`

Тест config/tests.rs:1919–1933 проверяет настройки компактного режима, языка и подавления карточек, включая обычный размер у пустого JSON. Видимость окна он не измеряет и невозможность её записи проверяет отдельный тест 1893–1913. Сохранить все четыре assertion и переименовать этот тест по его входу и результату.

### 04.37 · Описание плеера называет уже реализованное заполнение пауз отложенной работой

**10 − 5 = 5** · Упростить · низкий риск.

`overlay-backend/src/session_audio.rs:4–6` · `overlay-backend/src/session_audio.rs:10–12` · `overlay-backend/src/session_audio.rs:229–232`

recorder.rs:306–326,368–380 уже дополняет WAV тишиной по временным меткам каждого канала. Поэтому описание отложенного WAV padding устарело. Сохраняются независимый запуск каналов и отдельный случай старых записей. Для новых записей остаточная погрешность может расти сверх долей секунды после лимитов паузы или суммы пауз (recorder.rs:74–89). Оставить описание запасного расчёта для старых меток (session\_audio.rs:233–237).

### 15.02 · Манифест объясняет выбор уже отсутствующего SAPI 5

**5 − 0 = 5** · Убрать без замены · низкий риск.

`overlay-backend/Cargo.toml:99–103`

В списке Cargo.toml:104–120 отсутствует Win32\_Media\_Speech. Озвучка уходит в отдельный процесс (src/tts.rs:1–8), а действующие причины включения Job Objects и прямой зависимости windows-core остаются рядом со списком. Абзац про SAPI 5 и ISpVoice больше не описывает сборку.

### 17.39 · Описания расшифровки стоят у чужой функции или расходятся с исполнением

**12 − 7 = 5** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/aux_windows/transcript.rs:44–51` · `slint-experiment/src/bin/overlay_host/aux_windows/transcript.rs:811–812` · `slint-experiment/src/bin/overlay_host/aux_windows/transcript.rs:882` · `slint-experiment/src/bin/overlay_host/aux_windows/transcript.rs:1343`

Документация действий и причин перепривязки на \`transcript.rs:44–51\` сейчас прикреплена к \`clear\_transcript\_marks\`, у которой уже есть своё описание (52–53). Поиск отдельно собирает тексты и меняет строки (834–849). Результат записывает worker на 1199 до обработки таймером, а цвет голоса выставляет \`apply\_voice\_labels\` (572–603). Три строки описания у \`wire\_transcript\_actions\` и четыре строки точечных замен сохраняют правила модели, переоткрытия, поиска и цветов.

### 20.28 · В мастере упоминается больше не существующая функция освобождения микрофона

**7 − 2 = 5** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/wizard.rs:17–20` · `slint-experiment/src/bin/overlay_host/wizard.rs:22–24`

Устройство освобождается при уничтожении MicGuard (overlay\_host\_windows.rs:423–447, wizard.rs:272–285). Импорт в wizard.rs:28–33 явный, release\_mic упомянута только как прежнее устройство. Реальные точки запуска живут в overlay\_host\_windows.rs:5050–5063 и settings\_controller.rs:512–524. Двух строк достаточно, чтобы закончить описание явных импортов и объяснить освобождение guard. Мотив единоличного захвата уже описан в wizard.rs:254–256.

### 21.40 · Комментарий о добавлении служебного префикса противоречит коду сразу под ним

**5 − 0 = 5** · Убрать без замены · низкий риск.

`slint-experiment/src/bin/overlay_host/tile_followup.rs:442–446`

Старые маркеры только удаляются (:448–451). В истории остаётся исходный текст (:457–460), новая инструкция строится в reframe\_for\_send (:571–575). Соседнее объяснение :452–456 уже описывает причину и поведение.

### 03.12 · Комментарий приписывает локальному F8 подстановку из облака

**4 − 0 = 4** · Убрать без замены · низкий риск.

`overlay-backend/src/config.rs:2108–2111`

Размер предпросмотра объясняет, почему выводится одна строка, но локальный F8 использует vision\_local\_\* с подстановкой из ai\_local\_\* (config.rs:982–989). Облачные значения относятся к отдельной ветке 957–964. Удаление ошибочного обоснования не изменит маршрутизацию. Исправление отображения рассмотрено в 03.03.

### 03.30 · Объявление готовых фрагментов ошибочно документирует модуль восстановления кодировки

**4 − 0 = 4** · Убрать без замены · низкий риск.

`overlay-backend/src/config.rs:14–17`

Rust связывает внешний doc-комментарий config.rs:14–17 с mod repair на 18. Реальное пояснение о выносе данных уже есть в config/snippets.rs:1–6, а объявление тестов находится в config.rs:2187–2188. Обе ссылки на структуру модуля остаются доступны из объявлений.

### 05.16 · Вводное описание обещает всегда работающий автоматический сбор и дополнительную модель

**7 − 3 = 4** · Упростить · низкий риск.

`overlay-backend/src/memory/mod.rs:8–14`

В memory/mod.rs:14 модель уже обозначена как будущая, но обязательный запуск эвристики на 13 расходится с settings\_memory.rs:129–148,344–367. Пользователь запускает просмотр последних 12 сеансов кнопкой. bridge.rs:489–514 принимает готовые предложения. Сохранить описание одобрения и роли контекста.

### 15.07 · Описание крейта застряло на переносе семи модулей

**5 − 1 = 4** · Упростить · низкий риск.

`overlay-backend/src/lib.rs:1–5`

Назначение библиотеки и отсутствие Tauri стоит сохранить. Cargo.toml:4–13 описывает библиотеку, а src/lib.rs:7–70 объявляет существенно больше семи модулей. Указанный исторический этап переноса больше не объясняет текущую точку входа.

### 15.08 · В корне крейта неверно описаны захваты macOS и Linux

**6 − 2 = 4** · Упростить · низкий риск.

`overlay-backend/src/lib.rs:10–12` · `overlay-backend/src/lib.rs:16–18`

На macOS реальный системный захват идёт через Core Audio с разрешением ОС, см. src/audio\_macos.rs:1–9,25–32,847–857. На Linux работает PulseAudio-интерфейс PipeWire (src/audio\_linux.rs:1,337). Платформенную заглушку по-прежнему выбирает отдельная ветка src/lib.rs:22–24.

### 15.29 · Документация OCR обещает отдельные пины распакованных файлов

**8 − 4 = 4** · Упростить · низкий риск.

`overlay-backend/src/ocr.rs:27–34`

Встроенный пин проверяет весь скачанный архив до tar (src/ocr\_install.rs:57–68). Последующая проверка :78–92 проверяет наличие файлов, без индивидуальных хешей. Windows NSIS не включает Tesseract (scripts/slint-installer.nsi:56–85). В замене сохранить границу доверия при повторном запуске и приоритет копии рядом с exe.

### 15.40 · Служебный комментарий про удалённую обёртку vision

**4 − 0 = 4** · Убрать без замены · низкий риск.

`overlay-backend/src/vision.rs:206–209`

src/vision.rs:6–8 уже объясняет общий транспорт. Действующий захват вызывает stream\_chat\_endpoint с VISION\_MAX\_TOKENS (vision\_capture.rs:1019), а служба 489d2db3 отдельно подбирает режим и отправляет запрос (main.rs:3415–3450). Комментарий об удалённом stream\_vision не задаёт поведение и описывает прежнюю диспетчеризацию.

### 17.40 · Комментарии проигрывателя обещают скрытие звука и поведение, которого нет

**10 − 6 = 4** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/transcript_player.rs:12–13` · `slint-experiment/src/bin/overlay_host/transcript_player.rs:124–125` · `slint-experiment/src/bin/overlay_host/transcript_player.rs:209–210` · `slint-experiment/src/bin/overlay_host/transcript_player.rs:239–240` · `slint-experiment/src/bin/overlay_host/transcript_player.rs:420–421`

Сохранить смысл локального вывода, уточнив, что захват звука системного устройства зависит от трансляции. Ошибка WSOLA даёт пустой фрагмент (\`transcript\_player.rs:155–176\`), поле \`stream\` даёт микшер после создания (295), а отказ устройства не меняет \`has\_audio\`: модель показывает отдельный статус (\`transcript.rs:354–355,379–388\`, \`ui/transcript.slint:820–822\`). Шесть строк замены достаточно для точных описаний локального звука, пропущенного фрагмента, времени жизни микшера и ошибок загрузки.

### 19.32 · Ветку только для macOS объясняют измерениями WASAPI и COM

**5 − 1 = 4** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_controller.rs:361–365`

Для поддерживаемых платформ исключение Windows и Linux в settings\_controller.rs:355–359 оставляет macOS. Там перечисление идёт через audio::list\_devices на рабочем потоке (373), а замеры COM относятся к другому пути. Оставить короткую причину раннего показа окна и асинхронного заполнения списка. В 0.41 и 0.42 RC2 этого комментария уже нет.

### 21.39 · Описание голосового запроса по-прежнему обещает общий с F9 поток и только Groq

**9 − 5 = 4** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/tile_controller.rs:113–114` · `slint-experiment/src/bin/overlay_host/tile_ptt.rs:74–80`

Независимый первичный запрос вызывает выбранный движок (config.rs:1162–1184, tile\_ptt.rs:303–313) и PttStreamSink (:393–412). Общий поток использует голосовое уточнение (overlay\_host\_windows.rs:3382), поэтому пояснение о вытеснении стоит сохранить с верным списком маршрутов.

### 22.10 · Комментарий представляет копирование выделенных строк как будущую работу

**4 − 0 = 4** · Убрать без замены · низкий риск.

`slint-experiment/src/bin/overlay_host/tile_copy.rs:81–84`

aux\_windows/transcript.rs:299–322 уже собирает отмеченные строки и передаёт Some(&amp;sel). Аргумент используется в tile\_copy.rs:88–95. Тест selected в tile\_copy.rs:1086–1092 проверяет реальное ограничение строк. Устаревшее обещание можно убрать целиком, формат и назначение selected уже описаны в 74–80.

### 25.05 · Описание AppState осталось от каркаса миграции

**4 − 0 = 4** · Убрать без замены · низкий риск.

`slint-experiment/src/app_state.rs:8–11`

Arc&lt;Mutex&lt;AppState&gt;&gt; на app\_state.rs:3–6 описывает живую схему. Обещание дорастить каркас опровергают текущие поля таймера, паузы и локального ИИ (34–81) и использование состояния в overlay\_host\_windows.rs:1522–1546. Для чтения текущего кода достаточно первого абзаца.

### 26.17 · Рестарт давно рисуется через SVG

**4 − 0 = 4** · Убрать без замены · низкий риск.

`slint-experiment/ui/overlay_bar.slint:1030–1033`

Фактический Chip на overlay\_bar.slint:1034–1039 использует restart.svg и отдельную доступную подпись. SVG есть в icon\_guard.rs:38. Предыдущие строки 1028–1029 о назначении и подтверждении перезапуска верны и сохраняются.

### 06.30 · Описание восстановления llama ссылается на другую функцию и старый таймаут

**8 − 5 = 3** · Упростить · низкий риск.

`overlay-backend/src/local_ai.rs:1697–1704`

Сохранить причины не перезапускать уже отвечающий сервер и вызывать функцию из рабочего потока. Фактическая цель вызова restart\_llama\_server (overlay-backend/src/local\_ai.rs:1706-1722), а не switch\_local\_model. Возможны две проверки готовности с бюджетом по 120 секунд (131,1783-1785,1818-1820), отдельно идут остановка и ожидание VRAM. Заменить комментарий пятью строками о сохранении ответа, вызове restart, двух бюджетах, Whisper и рабочем потоке.

### 09.26 · Комментарий сводки неверно объясняет проверку отсутствия частей

**5 − 2 = 3** · Упростить · низкий риск.

`overlay-backend/src/runtime.rs:1003–1004` · `overlay-backend/src/runtime/summary_plan.rs:92–94`

Ошибочные и пустые результаты существующих частей уже приводят к выходу на runtime.rs:945–955. Следующее is\_empty защищает от плана без частей, который десериализация conspect.rs:213–224 допускает, а retry загружает на runtime.rs:406–426. Отдельный gate кнопки требует две строки (summary\_plan.rs:14–15,95–99, runtime/tests.rs:94–103). Правятся два объяснения, обе рабочие проверки остаются.

### 15.01 · Манифест описывает прежние аудиоплатформы

**5 − 2 = 3** · Упростить · низкий риск.

`overlay-backend/Cargo.toml:70–74`

Windows-привязка зависимостей в Cargo.toml:75–123 верна. На macOS и Linux lib.rs:13–21 выбирает собственные реализации захвата, на остальных ОС lib.rs:22–24 оставляет явную заглушку. Короткое описание Windows-секции и разделения платформ сохраняет назначение.

### 15.15 · Два комментария пересказывают trim

**3 − 0 = 3** · Убрать без замены · низкий риск.

`overlay-backend/src/download.rs:19–20` · `overlay-backend/src/download.rs:98`

В src/download.rs:21 и :99 видно, что удаляется пробельное обрамление. Комментарий к URL обещает также удаление управляющих символов, хотя trim удаляет только пробельные. Отказ для иных схем, параметры curl и проверка хеша остаются в строках 22–45,95–108.

### 15.20 · Поиск по базе описан как инвертированный индекс и дешёвое копирование

**5 − 2 = 3** · Упростить · низкий риск.

`overlay-backend/src/kb.rs:5–7` · `overlay-backend/src/kb.rs:162–163`

src/kb.rs:74–85 хранит в OnceLock линейный список, а :186–224 обходит его и клонирует лучшие записи со String. Стоит описать ранжированный поиск по кешированным полям и выдачу копий. Объяснение пользы кеша уже есть в строках 29–32.

### 18.18 · Комментарий неверно описывает сброс флага установки

**4 − 1 = 3** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_local_ai.rs:180–183`

Сам process-global guard защищает разные операции и снимается в Drop (app\_state.rs:110–134). Однако закрытие скрывает окно и сохраняет экземпляр (settings\_controller.rs:1518–1524, 1545), а повторное заполнение читает текущий local-ai-installing, не обнуляя его (2251–2263). Оставить пояснение общей блокировки и срока RAII без утверждения о сбросе boolean.

### 23.31 · Комментарий ошибочно утверждает, что в проекте нет log

**3 − 0 = 3** · Убрать без замены · низкий риск.

`slint-experiment/src/slint_session.rs:2116–2118`

В slint-experiment/Cargo.toml:96 явно объявлен log, app\_bootstrap.rs:18–21 им пользуется. Выбор вывода в stderr виден в самих функциях :2119–2124 и сохраняется.

### 26.16 · Комментарий ошибочно описывает одиночный mouse-up как отмену захвата

**5 − 2 = 3** · Упростить · низкий риск.

`slint-experiment/ui/capture_overlay.slint:170–174`

Строки 175–179 в capture\_overlay.slint оставляют окно открытым при отпускании без начатого drag. cancelled на 185–186 вызывается для начатого, но малого выделения. Это различие покрывает rc3\_regression\_guard.rs:29–44. Оставить пояснения про порог и фантомное отпускание.

### 26.18 · Импорт Metrics в компонентах не зависит от реэкспорта root

**5 − 2 = 3** · Упростить · низкий риск.

`slint-experiment/ui/index.slint:29–33`

В overlay\_bar.slint:14, tile.slint и других файлах Metrics разрешается прямым импортом из metrics.slint. Экспорт index.slint:36–52 обслуживает корневой API и генератор глобалов (tools/slint-remote-schema/src/main.rs:49–55). Исправляется объяснение, реэкспорт нужен.

### 36.20 · Пояснение build-only потеряло обязательные сопутствующие компоненты

**5 − 2 = 3** · Упростить · низкий риск.

`scripts/build-slint-release.ps1:9–13`

На новых Windows отдельный EXE иногда открывает интерфейс, но описанный перенос теряет два речевых sidecar и подобранную DirectML.dll, которая на старой Windows нужна уже при запуске (scripts/build-slint-release.ps1:37–105, scripts/slint-installer.nsi:55–76). Достаточно указать запуск из собранного release-каталога с соседними файлами или установщик (-Installer). Nemotron входит в комплект этого снимка, а 0.41 и 0.42 RC2 поставляют его иначе (external/529cd410/scripts/slint-installer.nsi:81–86, external/e891082c/scripts/slint-installer.nsi:81–86).

### 05.29 · Заголовок модуля отрицает наличие операций удаления

**5 − 3 = 2** · Упростить · средний риск.

`overlay-backend/src/persistence/maintenance.rs:6–10`

Ремонт в maintenance.rs:181–212 сохраняет пользовательские строки. Но в этом же модуле очистка из 368–383 доходит до DELETE на 418–420. Описать отдельно гарантии ремонта, подтверждаемое удаление из разрешённых таблиц и обязательность резервной копии.

### 03.27 · Документация для выбора модели описывает другой метод

**10 − 8 = 2** · Упростить · низкий риск.

`overlay-backend/src/config.rs:783–787` · `overlay-backend/src/config.rs:902–906`

Ветка облачного моста остаётся для cloud и неизвестных значений (config.rs:857–868). Ей предшествуют отдельные MLX, локальный сервер, прямые API и Codex, который на неподдерживаемой платформе возвращает незаполненный адрес (791–856). Документация 902–906 описывает Option и подстановки из vision\_endpoint (946–1020), хотя прикреплена к булевой проверке (908–918). Сохранить полезное описание в правильном месте.

### 04.36 · Комментарий о подготовке распознавания ссылается на старый объём чтения

**3 − 1 = 2** · Упростить · низкий риск.

`overlay-backend/src/re_transcribe.rs:197–199`

Стартовая проверка конфигурации перед чтением нужна (re\_transcribe.rs:200–206). Обещание разового чтения 230 МБ относится к load\_wav\_pcm с двухчасовым пределом (137–146), а transcribe\_session читает окна (237–259). Максимальное окно Cloud содержит 600 × 16000 отсчётов i16, то есть 19,2 МБ PCM без учёта выделенной ёмкости. Обновить только комментарий.

### 04.38 · В описании очистки обещана защита активной записи по времени каталога

**5 − 3 = 2** · Упростить · низкий риск.

`overlay-backend/src/recorder.rs:495–497` · `overlay-backend/src/recorder.rs:547–548`

Правило проверяет mtime каталога (recorder.rs:510–532,575–591). На Unix рост содержимого уже открытого WAV не обновляет mtime родительского каталога. Поэтому 30 секунд защищают недавно изменённые каталоги, а не подтверждают, что запись уже остановлена. Полезное правило выдержки сохранить, убрать обещание защиты активной записи по этому признаку.

### 04.39 · Комментарий утверждает, что при ошибке объект записи сразу уничтожается

**3 − 1 = 2** · Упростить · низкий риск.

`overlay-backend/src/recorder.rs:330–332`

После ошибки write\_sample код выставляет failed и выходит из цикла (recorder.rs:329–340). writer остаётся в ChannelWriter до finalize (346–352). Запрет снова открыть и усечь файл обеспечивает ранний возврат на 293–295. Комментарий должен описывать этот запрет и финализацию при выходе потока.

### 05.44 · Несколько комментариев называют обычное открытие базы режимом только для чтения

**7 − 5 = 2** · Упростить · низкий риск.

`overlay-backend/src/memory/context_builder.rs:164–165` · `overlay-backend/src/memory/summary_ref.rs:168–170` · `overlay-backend/src/persistence/mod.rs:73–74`

Само чтение в context\_builder.rs:177–185 и summary\_ref.rs:173–176 не редактирует записи. Но persistence/mod.rs:75–77 вызывает обычное Store::open, которое может создать каталог, файл, копию и применить миграции (sqlite\_store.rs:36–68). Архив через тот же Store удаляет сеанс в aux\_windows/archive.rs:436–440. Уточнить назначение выборок и возможность записи при открытии.

### 07.23 · Описание выбора GGUF пропускает явную модель 4B

**5 − 3 = 2** · Упростить · низкий риск.

`overlay-backend/src/local_ai/model_state.rs:397–401`

Штатная установка стремится иметь 12B, но model\_state.rs:414–418,453–454 выбирает готовую 4B и при наличии 12B. Если обеих нет, 429–430 возвращает лишь ожидаемый путь. Сохранить смысл общего выбора при установке и запуске из local\_ai.rs:750,2367, уточнив порядок и чтение с диска. Проверка 26B на 405–412 остаётся.

### 12.11 · Комментарий дублирует флаг создания процесса Windows

**2 − 0 = 2** · Убрать без замены · низкий риск.

`overlay-backend/src/codex_subscription.rs:1384–1385`

creation\_flags находится в блоке cfg(windows) сразу перед единственным spawn (overlay-backend/src/codex\_subscription.rs:1423-1429). Окружение и флаг задают разные свойства Command. Порядок виден в самой функции, а причина предпочтения Desktop перед алиасом изложена отдельно (overlay-backend/src/codex\_subscription.rs:1454-1457). Сохранить флаг и комментарий к выбору кандидата.

### 15.03 · Комментарий к cc перечисляет только первый мост macOS

**4 − 2 = 2** · Упростить · низкий риск.

`overlay-backend/Cargo.toml:143–146`

Назначение cc и привязку к сборке macOS стоит сохранить. build.rs:17–43 собирает два аудиомоста и счётчик памяти, а список системных фреймворков включает AVFAudio и CoreAudio. Двух строк достаточно для актуального описания без повторного списка фреймворков.

### 15.05 · Заголовок build.rs приписывает Linux заглушку и упускает счётчик памяти

**4 − 2 = 2** · Упростить · низкий риск.

`overlay-backend/build.rs:1–4`

Вне целевой macOS build.rs:7–14 сообщает Cargo о входных файлах, но ничего не компилирует. Три фактических моста видны в build.rs:17–43. Linux самостоятельно захватывает звук (src/lib.rs:19–21 и src/audio\_linux.rs:337). В заголовке можно сохранить ограничение сборки мостов по целевой ОС.

### 15.17 · Часы здоровья ошибочно привязаны к WASAPI и Groq

**4 − 2 = 2** · Упростить · низкий риск.

`overlay-backend/src/health.rs:15–16` · `overlay-backend/src/health.rs:18–19`

Счётчик кадров обновляется на общем входе Slint даже при паузе и mute (slint-experiment/src/slint\_session.rs:873–889), а STT обновляет свой счётчик только для непустого текста после фильтра галлюцинаций (src/stt.rs:1042–1057). Две строки могут точно описать события для всех платформ и движков. Пороги остаются в src/health.rs:125–129.

### 15.41 · Документация vision-теста описывает прежний ответ на HTTP-ошибку

**5 − 3 = 2** · Упростить · низкий риск.

`overlay-backend/src/vision.rs:225–229`

src/ai/inspect.rs:178–195 записывает категорию сбоя транспорта или статус и размер тела. OpenAI-совместимый тест возвращает общий connection failed либо HTTP-статус, без цепочки с URL и фрагмента тела. Если описание переносится на test\_connection\_endpoint, эту формулировку следует отнести к HTTP-ветке, поскольку Codex обрабатывается отдельно (inspect.rs:108–145).

### 16.33 · Комментарий обещает активным задачам время до завершения после начала остановки Tokio

**4 − 2 = 2** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host_windows.rs:5353–5356`

На 5357 вызывается shutdown\_timeout сразу после явной остановки сеанса и серверов на 5336–5350. Тайм-аут ограничивает ожидание остановки среды, в частности уже запущенной блокирующей работы. Для обычной async-задачи он не означает отсрочку отмены до окончания HTTP-запроса. Точное пояснение на 5351–5352 стоит сохранить.

### 26.20 · Текстовая кнопка выхода теперь использует x.svg

**3 − 1 = 2** · Упростить · низкий риск.

`slint-experiment/ui/overlay_bar.slint:1086–1088`

На overlay\_bar.slint:1089–1094 кнопка закрытия использует x.svg с доступной подписью. Подтверждение на 1096–1116 остаётся встроенным в строку. Устаревший текст об ASCII и шрифтовом fallback заменить кратким описанием подтверждения.

### 28.04 · Комментарий палитры обещает несуществующую навигацию стрелками

**5 − 3 = 2** · Упростить · низкий риск.

`slint-experiment/ui/palette.slint:5–6` · `slint-experiment/ui/palette.slint:131–133`

FocusScope только закрывает окно и обрабатывает сочетания редактирования (slint-experiment/ui/palette.slint:83–109). Редактирование сбрасывает индекс, Enter открывает строку по текущему индексу (130–137), Rust выполняет поиск и открытие (slint-experiment/src/bin/overlay\_host/aux\_windows/help\_palette.rs:114–122,161–188). Сохранить описание Enter, бэкенда и ограничения LineEdit на 86–89. Упоминания навигации стрелками в двух местах убрать.

### 34.21 · Документирован только WASAPI для адаптера Tera, который работает и с CPAL

**4 − 2 = 2** · Упростить · низкий риск.

`suflyor-teratts/src/main.rs:124–126` · `suflyor-teratts/src/main.rs:430`

RealPlayer оборачивает Playback с WASAPI на Windows и CPAL на остальных целях (suflyor-teratts/src/main.rs:38–42,430–458, suflyor-teratts/Cargo.toml:33–37). Заменить формулировки двумя строками, сохранить назначение Player и возможность подставить FakePlayer (main.rs:701–746).

### 01.12 · Устаревший комментарий о нереализованном исключении на Linux

**1 − 0 = 1** · Убрать без замены · низкий риск.

`slint-experiment/tests/linux_platform.rs:10`

win32.rs:1162–1169 передаёт запрос Linux-адаптеру. В native/linux/window.rs:43–55,233–240 отсутствующий идентификатор отклоняется, а существующий получает no\_screen\_share с проверкой результата. При remote-ui используется правило слоя из native/remote/window.rs:25–35,77–79. Обе реализации есть. Оставить оговорку про живую проверку в linux\_platform.rs:9.

### 02.27 · Комментарий macOS о неподдерживаемых пробах устарел

**3 − 2 = 1** · Упростить · низкий риск.

`overlay-backend/src/audio_macos.rs:7–9`

В audio\_macos.rs:287–302 уже выполняются запросы default input/output к Core Audio, а :595–640 запускают нативную запись. Ограничение устройствами по умолчанию реально, как и возможность пустого списка. Безусловный unsupported есть в запасной реализации (audio\_unavailable.rs:55–58,84–88,112–119). Переписать вводные строки, сохранив предупреждение о разрешении TCC. Отсутствие воспроизведения в активной пробе разобрано в 02.01.

### 02.29 · Описание системной пробы ошибочно обещает запись микрофона

**1 − 0 = 1** · Убрать без замены · низкий риск.

`overlay-backend/src/audio.rs:616`

record\_sys\_blocking всегда передаёт AudioSource::System на audio.rs:623–630. Кнопка хоста вызывает его для системной пробы (overlay\_host\_windows.rs:1618–1637), отдельный микрофонный вызов живёт на audio.rs:760–769. Первая строка документации неверна. Строки :617–622 сохраняют полезное описание длительности, блокировки и назначения.

### 02.31 · Документация старта macOS пропускает немедленную ошибку запуска микрофонного потока

**7 − 6 = 1** · Упростить · низкий риск.

`overlay-backend/src/audio_macos.rs:29–32` · `overlay-backend/src/audio_macos.rs:386–388`

Отказ ОС создать audio-mic выходит из start\_capture через ? до создания audio-sys (audio\_macos.rs:421–427,464–474). Если микрофонный поток создан, при отказе System наличие mic\_worker даёт Ok с одним источником (:433–462,475–501). Временно недоступный микрофон тоже может оставить живой worker. Описать два условия синхронного отказа и сохранить пояснение, что исход нативного запуска System приходит позже.

### 03.11 · Комментарий обещает исходный бюджет в один доллар

**2 − 1 = 1** · Упростить · низкий риск.

`overlay-backend/src/config.rs:378–379`

Один доллар относится к прежнему значению и может остаться в сохранённом файле. Сейчас и новая установка, и JSON без поля используют 0 (config.rs:384–385,738,1306–1317). Сброс счётчика подтверждает slint-experiment/src/slint\_session.rs:507. Оставить его описание.

### 03.13 · Стандартный голос и модель подготовки описаны для старых настроек

**4 − 3 = 1** · Упростить · низкий риск.

`overlay-backend/src/config.rs:57` · `overlay-backend/src/config.rs:218–220`

Настройка новой установки выбирает claude-sonnet-4-6 и Tera с tera:ru\_f1 (config.rs:663–664,700–701). Пустая пара полей у старого файла переводится на Tera, а tts::parse\_engine для неизвестного значения по-прежнему выбирает Piper (config.rs:1590–1598, overlay-backend/src/tts.rs:24–42). Оставить в описании резервный движок, отдельную диаризацию и локальный характер настройки.

### 04.40 · Два разных каталога в комментарии названы одним

**2 − 1 = 1** · Упростить · низкий риск.

`overlay-backend/src/conspect.rs:356–357`

Конспект хранится в conspects (conspect.rs:33,154–155), разбор в debriefs (360–361). Общие корень, проверка имени и схема временного файла. Уточнить это в 356–357, сохранив пояснение о самостоятельном текстовом файле разбора.

### 05.30 · Описание обещает продолжить ремонт после отказа резервного копирования

**2 − 1 = 1** · Упростить · низкий риск.

`overlay-backend/src/persistence/maintenance.rs:245–246`

При ошибке VACUUM INTO на maintenance.rs:259 ещё возможна обычная копия. Если и она не удалась, None на 282 останавливает ремонт на 67–77 и очистку на 410–413. Заменить только неверное обещание продолжения.

### 05.46 · Индексатор и поиск всё ещё описаны как будущие изменения

**2 − 1 = 1** · Упростить · низкий риск.

`overlay-backend/src/persistence/mod.rs:21–22`

Индексатор уже экспортируется в persistence/mod.rs:30 и вызывается на 57, а запрос FTS5 с ранжированием реализован в sqlite\_store.rs:411–435. Сохранить фразу о сокрытии деталей SQLite и снять упоминание будущих изменений.

### 07.21 · Описание подключения к работающей Strata меняет порядок действий

**2 − 1 = 1** · Упростить · низкий риск.

`overlay-backend/src/local_ai/strata.rs:1103–1104`

На strata.rs:1108–1114 неудачная проба немедленно возвращает ошибку, до освобождения встроенного движка на 1116 дело не доходит. Уточнить порядок одной строкой, сохранив требование блокировки на 1105. Вызов работающей Strata идёт из settings\_local\_ai.rs:2967–2969.

### 07.40 · Указано заниженное время поиска локальных серверов

**2 − 1 = 1** · Упростить · низкий риск.

`overlay-backend/src/local_ai/running.rs:111–112`

Порты проверяются параллельно, но внутри running.rs:71–91 после соединения идут два последовательных запроса. Каждый может занять почти две секунды. На 120–123 поток ждёт их завершения. Убрать только обещание двух секунд, сохранив указание о фоновом запуске, как на settings\_local\_ai.rs:2078–2079.

### 07.42 · Комментарий о недоступности 4B после обновления не соответствует явному выбору

**2 − 1 = 1** · Упростить · низкий риск.

`overlay-backend/src/local_ai/model_state.rs:309–310`

В автоматическом выборе запаса model\_state.rs:437–444 приоритет у 12B, но при явном выборе 4B используется и после обновления по 414–418,453–454. Это закреплено tests.rs:502–507. Оставить описание двух допустимых моделей, убрать ограничение сроком обновления.

### 10.28 · Документация шумового фильтра описывает обратное значение true

**2 − 1 = 1** · Упростить · низкий риск.

`overlay-backend/src/stt.rs:671–672`

true выдаётся после прохождения обоих порогов, и живой STT только тогда отправляет буфер при прочих выполненных условиях. Тест на устойчивый сигнал тоже ждёт true. Заменить перевёрнутое описание одной строкой и оставить объяснение защиты от галлюцинаций и оба порога (overlay-backend/src/stt.rs:546-568,671-715,1633-1643).

### 10.30 · Комментарий к проверке SHA-256 обещает остаток файла после обычного несовпадения

**2 − 1 = 1** · Упростить · низкий риск.

`overlay-backend/src/diar_install.rs:279–280`

При обычном несовпадении суммы verify\_sha256 пытается немедленно удалить временный файл. При ошибке чтения или удаления остаток возможен. Достаточно описать условный остаток и повторную очистку через clean\_stale. Проверка суммы и резервная очистка сохраняются (overlay-backend/src/download.rs:95-109, overlay-backend/src/diar\_install.rs:206-210,278-281,359-375).

### 12.04 · Комментарий к разбору запроса отрицает декодирование

**2 − 1 = 1** · Упростить · низкий риск.

`overlay-backend/src/bridge.rs:245–246`

Путь и имена действительно идут без декодирования, но значения проходят percent\_decode (overlay-backend/src/bridge.rs:248-258,262-288). Плагин передаёт query через urllib.parse.urlencode (integrations/hermes-plugin/suflyor/\_\_init\_\_.py:44-46). Сжать комментарий до одной строки о декодировании значений.

### 13.07 · Описание двойной загрузки выдаёт историческую конфигурацию за текущую

**4 − 3 = 1** · Упростить · низкий риск.

`overlay-backend/examples/stt_double.rs:1–4`

Сохранить исторический сценарий и ручную точку входа, на которую ссылается docs/read-aloud-status.md:14–17. В четырёх строках смешаны условия старого сбоя и текущая сборка. Cargo теперь держит sherpa-onnx в отдельном процессе (overlay-backend/Cargo.toml:37–42; scripts/build-slint-release.ps1:23–42). В приложении предварительная валидация и live STT берут модель из одного кэша (overlay-backend/src/stt.rs:284–292, 384–395, 822–834). Три строки описания могут сохранить историю, прямые две загрузки в пробе и текущую изоляцию рантаймов.

### 14.18 · Комментарий о двух моделях MLX устарел

**1 − 0 = 1** · Убрать без замены · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_mlx.rs:1`

Комментарий считает две модели, но роли используют LFM, Qwen и общую Gemma (settings\_mlx.rs:15–23, mlx\_install.rs:194–218). Указание на macOS и загрузку по запросу уже есть в рабочем условии и интерфейсе (settings\_mlx.rs:205–208,223–227,252–256, settings\_panel.slint:2656–2659). Удаление первой строки не убирает эту информацию.

### 15.35 · Загрузчик обновления описан как потоковая запись

**3 − 2 = 1** · Упростить · низкий риск.

`overlay-backend/src/update.rs:6–8`

src/update.rs:209–218 целиком читает тело в память, а :261–264 записывает после проверок. В двух строках можно описать проверку исходного URL и контрольной суммы до записи. Утверждение о потоковой записи из заголовка убрать.

### 16.34 · Описание источника конфигурации отстаёт от текущих настроек

**2 − 1 = 1** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host_windows.rs:525–526`

Конфигурация загружается на 527 и уже изменяется из настроек через 3998–4006 и settings\_controller.rs:105, а общий тайм-аут также меняется на 4015–4023. Одной строки достаточно, чтобы описать реально используемое общее состояние.

### 18.19 · Перепутан порядок сохранения и перезапуска модели

**3 − 2 = 1** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_local_ai.rs:651–653`

У пользовательского GGUF и штатных моделей один запуск в settings\_local\_ai.rs:814–819, а apply\_llama\_choice и запись выполняются только после положительного switch\_commits\_choice в 821, 851–858. Уточнить порядок. Разграничение с распознаванием речи полезно и подтверждается отдельным want\_whisper и отсутствием зачистки порта в 842–845.

### 19.34 · Описание Hermes не учитывает сетевой режим и поле только для чтения

**3 − 2 = 1** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_hermes.rs:4–6`

Loopback — исходная настройка, а bridge.rs:158–162 поддерживает настраиваемую привязку. Поле токена только для чтения в Slint (settings\_panel.slint:3945–3951) и QML (TabHermes.qml:99–108), хотя кнопка создаёт новый. Уточнение сохраняет направление связи, режим по умолчанию, условие запуска и смысл генерации.

### 21.41 · Описание облачного маршрута ошибочно обещает выбор модели моста при любой настройке

**3 − 2 = 1** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/tile_routes.rs:24–26`

Для прямых OpenAI, Anthropic и Codex вызов tile\_routes.rs:61 идёт в ai\_endpoint(true), выбор моста для прочих провайдеров описан в config.rs:872–899. Сохранить указание на разовый выбор без смены постоянной настройки.

### 21.43 · Описание голосового уточнения называет старый логический флаг маршрута

**3 − 2 = 1** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/tile_followup.rs:202` · `slint-experiment/src/bin/overlay_host/tile_followup.rs:213–214`

Фактический тип в tile\_followup.rs:206–208 и вызов :293,323 используют AskRoute с третьим вариантом Cloud (tile\_routes.rs:19–27). Получатель на overlay\_host\_windows.rs:3362–3391 передаёт именно его. Сохранить описание канала и таймера.

### 21.44 · Инструкция для F9 всё ещё обещает отправить предварительно сохранённый снимок

**3 − 2 = 1** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/tile_ask.rs:333` · `slint-experiment/src/bin/overlay_host/tile_ask.rs:350` · `slint-experiment/src/bin/overlay_host/tile_ask.rs:581`

В снимке чтение на tile\_ask.rs:632 действительно есть, но с момента создания runtime\_state.rs:225–227 в бинарнике нет записи Some. Отдельный F8 передаёт изображение напрямую в vision\_capture.rs:982–1003. Исправить инструкцию вместе с исключением неиспользуемой обработки, сохранив сведения о стенограмме и отмене.

### 22.01 · К перезапуску прикрепилось описание прозрачности окна

**1 − 0 = 1** · Убрать без замены · низкий риск.

`slint-experiment/src/bin/overlay_host/bar_tray.rs:63`

Строка документирует HWND, но стоит на spawn\_relaunch. В bar\_tray.rs:76–123 есть только перезапуск через systemd либо запуск копии процесса с --relaunch. Прозрачность действительно настраивается отдельно в apply\_overlay\_hwnd:482–489. Описание передачи управления на 64–75 сохранить.

### 23.33 · Комментарий обещает только журнал при ошибке разбора, UI уже показывает сообщение

**3 − 2 = 1** · Упростить · низкий риск.

`slint-experiment/src/slint_session.rs:2008–2010`

При ошибке завершения AI runtime.rs:145–159 записывает её в журнал и вызывает spawn\_debrief\_notice. При отказе на более раннем этапе :2035–2064 тоже есть сообщения, но при отключённой функции и короткой встрече вывод действительно подавлен. Сохранить описание фонового выполнения и параметров.

### 24.12 · Документация Skip Taskbar приписывает параметру переключение

**4 − 3 = 1** · Упростить · низкий риск.

`slint-experiment/src/win32.rs:414–417`

skip\_taskbar\_exstyle игнорирует skip и нормализует WS\_EX\_TOOLWINDOW/APPWINDOW в обоих случаях (win32.rs:425–444,467–471). Hide/show выполняется при изменении стиля. Исправить утверждение о переключении на 414–417, оставив зависимость от показа. Объяснение 463–464 уже точное и защищает смысл сохранённого публичного аргумента. POSIX-реализация на 1199–1206 этим Win32-комментарием не описывается.

### 24.17 · Комментарий двусмысленно описывает число запросов к Hyprland

**2 − 1 = 1** · Упростить · низкий риск.

`slint-experiment/src/native/linux/desktop.rs:192–193`

В close выполняется получение списка bind, затем максимум один eval для всего непустого скрипта (desktop.rs:187–195). unbind\_script:205–226 добавляет команду для каждого принадлежащего приложению сочетания. Фраза «One request for every binding» допускает чтение «по запросу на каждое», хотя следующая строка описывает это как прошлый способ. Одной строкой пояснить пакетную отправку ради ограничения stop (scripts/install-linux.sh:119), сохранив назначение и фильтр владения.

### 31.14 · Комментарий ошибочно обещает пересборку списка говорящих при переименовании

**2 − 1 = 1** · Упростить · низкий риск.

`omarchy-plugin/views/archive/Diarization.qml:14–15`

При rename\_speaker Rust сохраняет имя, обновляет модель реплик и has-speaker-names, а обновление списка говорящих намеренно пропускает (transcript.rs:1079–1113). Реальный потребитель speakerKeys остаётся: при переключении на голоса Rust снова выставляет список (1055–1063), и Diarization.qml:142–158 сохраняет делегаты при тех же id. Исправить только причину в комментарии.

### 33.15 · Комментарий о закрытии stdin описывает старую схему остановки

**2 − 1 = 1** · Упростить · низкий риск.

`suflyor-tts/src/main.rs:147–148`

В worker остаётся Sender, который создаётся при clone (suflyor-tts/src/main.rs:149–166). EOF или ошибка чтения приводит к Message::Shutdown (154–162), break (319) и остановке активного плеера (358–363). Две строки заменить одной о Shutdown, сохранить объяснение остановки после выхода клиента.

### 34.20 · Комментарий про ленивую загрузку Tera устарел

**3 − 2 = 1** · Упростить · низкий риск.

`suflyor-teratts/src/main.rs:489–491`

Движок загружается до READY (suflyor-teratts/src/main.rs:576–609), затем уже созданный объект передаётся в synth\_worker (616–630). Отложено чтение конкретного стиля (suflyor-teratts/src/tera.rs:155–156). Две строки вместо трёх сохранят назначение выделенной нити и реакцию на STOP, без неверной очередности загрузки.

## Лишние условия и операции (77) · 297 стр.

### 03.18 · Повторение стандартных значений Serde у полей Config

**37 − 0 = 37** · Упростить · средний риск.

`overlay-backend/src/config.rs:36` · `overlay-backend/src/config.rs:64` · `overlay-backend/src/config.rs:83` · `overlay-backend/src/config.rs:85` · `overlay-backend/src/config.rs:95` · `overlay-backend/src/config.rs:98` · `overlay-backend/src/config.rs:102` · `overlay-backend/src/config.rs:116` · `overlay-backend/src/config.rs:120` · `overlay-backend/src/config.rs:124` · `overlay-backend/src/config.rs:127` · `overlay-backend/src/config.rs:131` · `overlay-backend/src/config.rs:138` · `overlay-backend/src/config.rs:147` · `overlay-backend/src/config.rs:151` · `overlay-backend/src/config.rs:153` · `overlay-backend/src/config.rs:159` · `overlay-backend/src/config.rs:178` · `overlay-backend/src/config.rs:180` · `overlay-backend/src/config.rs:182` · `overlay-backend/src/config.rs:187` · `overlay-backend/src/config.rs:189` · `overlay-backend/src/config.rs:191` · `overlay-backend/src/config.rs:198` · `overlay-backend/src/config.rs:206` · `overlay-backend/src/config.rs:215` · `overlay-backend/src/config.rs:221` · `overlay-backend/src/config.rs:225` · `overlay-backend/src/config.rs:261` · `overlay-backend/src/config.rs:298` · `overlay-backend/src/config.rs:323` · `overlay-backend/src/config.rs:367` · `overlay-backend/src/config.rs:416` · `overlay-backend/src/config.rs:432` · `overlay-backend/src/config.rs:443` · `overlay-backend/src/config.rs:450` · `overlay-backend/src/config.rs:505`

По закреплённому serde\_derive 1.0.228 (slint-experiment/Cargo.lock:5435–5436, serde\_derive/src/de.rs:763–784) аннотация поля берёт Default типа, а аннотация структуры берёт то же поле из Config::default(). Все указанные поля имеют String, bool, u32 или i32, а Config выводит Default (config.rs:29–31). Ручной Config::defaults() для новой установки остаётся отдельным. Именованные аннотации, например для ai\_provider и ai\_local\_context, сохраняются. Старый JSON и явные значения продолжают проверяться в config/tests.rs:471–499,575–583,1803–1819.

### 02.23 · Внешняя обработка ошибки восстановления Windows недостижима

**20 − 4 = 16** · Упростить · низкий риск.

`overlay-backend/src/audio.rs:183–191` · `overlay-backend/src/audio.rs:202–210` · `overlay-backend/src/audio.rs:224` · `overlay-backend/src/audio.rs:277`

capture\_with\_recovery приватна, оба вызывающих видны на audio.rs:183–210. Внутри ошибка либо записывается перед повтором, либо завершает цикл при stop. Единственный возвращаемый результат Ok(()) (:229–277). Прямые вызовы сохранят обработку ошибки создания потока на :192,211 и внутренние логи. Колбэк Windows отправляет уведомление в RouteWatcher (audio\_route.rs:265–286).

### 10.18 · Второе усечение подсказки Whisper недостижимо

**13 − 0 = 13** · Убрать без замены · низкий риск.

`overlay-backend/src/stt.rs:1215–1227`

Пользовательские ключи могут заполнить бюджет сами. Первое усечение гарантирует максимум 700 Unicode-символов и должно остаться. Между ним и вторым ограничением строка не меняется, поэтому выше 800 символов не бывает и предупреждение не срабатывает (overlay-backend/src/stt.rs:1141,1196-1228).

### 04.07 · Восстановление разбирает сводку, которая никогда не попадёт в результат

**14 − 2 = 12** · Упростить · низкий риск.

`overlay-backend/src/journal/recovery.rs:62` · `overlay-backend/src/journal/recovery.rs:87–98` · `overlay-backend/src/journal/recovery.rs:161`

Парсер выставляет has\_summary для любого разбираемого session\_summary, включая старую запись с text, пустой текст и запись только со счётчиками. Перед возвратом флаг всегда отсекает сессию (journal/recovery.rs:87–98,139–143). Оставить маркер завершения и вернуть summary: None. Поле структуры сохранить для build\_recovery\_block (overlay\_host/recovery.rs:74–78) и контракта IPC форка (external/489d2db3/overlay-backend/src/journal/recovery.rs:10,147–154).

### 08.23 · Повторное разрешение MLX в цикле всегда возвращает входные данные

**14 − 4 = 10** · Упростить · низкий риск.

`overlay-backend/src/ai/completion.rs:184–192` · `overlay-backend/src/ai/completion.rs:194` · `overlay-backend/src/ai/completion.rs:196–199`

В снимке completion.rs:184–192 заново создаёт endpoint с \`is\_local=false\`. control.rs:132–145 сразу возвращает его без разрешения, смены URL и фоновой работы. Сохранить внешний захват и жизнь разрешения на completion.rs:59–69,102–112 и проверки блокировки с исходным URL на 183 и 258–260. В RC2 completion.rs:162–176 принимает настоящий AiEndpoint: там разрешение и проверка изменённого адреса значимы. Вывод только для снимка.

### 19.35 · Ветка подсказки об ответах недостижима для необязательных компонентов

**11 − 1 = 10** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_controller.rs:1723` · `slint-experiment/src/bin/overlay_host/settings_controller.rs:1756` · `slint-experiment/src/bin/overlay_host/settings_controller.rs:1760–1761` · `slint-experiment/src/bin/overlay_host/settings_controller.rs:1771–1777`

Единственный вызов частной функции достижим только при !needed (settings\_controller.rs:1710–1723), то есть для Stt вне macOS с выбранным другим распознавателем. В QML уже передаётся вычисленная строка. Ветку ответов можно убрать, сохранив provider\_name для другого потребителя в 1798 и подсказки Whisper/Groq.

### 04.33 · Сигнал Stop повторяет закрытие канала записи

**12 − 4 = 8** · Упростить · средний риск.

`overlay-backend/src/recorder.rs:95` · `overlay-backend/src/recorder.rs:229–237` · `overlay-backend/src/recorder.rs:384` · `overlay-backend/src/recorder.rs:439`

RecMsg::Stop может послать только Drop (recorder.rs:95,229–237). Единственный SyncSender создаётся в 169 и хранится в SessionRecorder, feed только заимствует его (197–209). Его уничтожение перед join гарантирует вычитку очереди и обе финализации (396–443), как уже происходит при Full. Маска сбрасывается при выходе из того же потока. Закрытие Journal через ack относится к другому протоколу.

### 15.06 · Два недостижимых сообщения об отказе кросс-сборки macOS

**10 − 2 = 8** · Упростить · низкий риск.

`overlay-backend/build.rs:54–58` · `overlay-backend/build.rs:60–64`

Условие в build.rs:10 проверяет целевую ОС, а cfg при сборке скрипта проверяет хост. На хосте вне macOS ветка для цели macOS всегда завершается в build.rs:51. Добавление двух cfg к вызовам в строках 12–13 сохраняет первый отказ, диагностику и порядок трёх вызовов на macOS.

### 15.32 · Чёрные пиксели для недостижимой ветки BMP

**9 − 1 = 8** · Упростить · низкий риск.

`overlay-backend/src/ocr.rs:274–282`

Единственный рабочий вызов закрытого кодировщика следует за проверкой размеров через checked\_mul и длины BGRA (src/ocr.rs:149–171). Из x &lt; width и y &lt; height следует p + 3 ≤ need, даже если буфер длиннее нормы. Тест в строках 297–301 даёт полные 16 байт. Безопасный срез копирует те же три байта. Проверку на публичной границе оставить.

### 25.20 · Избыточные ветки очистки и недостижимый HR в основном Markdown

**9 − 1 = 8** · Упростить · низкий риск.

`slint-experiment/src/markdown.rs:270–272` · `slint-experiment/src/markdown.rs:497` · `slint-experiment/src/markdown.rs:519–523`

Пустая ветка Start(Paragraph) в списке попадает в такой же пустой catch-all (markdown.rs:476). Полезная обработка абзаца вне списка остаётся на 260–269. HR добавляется прямо на 453, тогда как kind\_slot получает значения только на 253–258,268,289–293,310. Сброс после flush на 525–527 охватывает и пустой raw при любом состоянии display и lang.

### 08.25 · Без снимка список частей уже гарантированно содержит только текст

**16 − 9 = 7** · Упростить · низкий риск.

`overlay-backend/src/ai/prompt.rs:162` · `overlay-backend/src/ai/prompt.rs:185` · `overlay-backend/src/ai/prompt.rs:187–191` · `overlay-backend/src/ai/prompt.rs:195–203`

В prompt.rs:151–203 текст добавляется один раз, изображение может дать ровно вторую часть. Выбор по Option сохраняет Text для продолжения и копирования вопроса, а при снимке — Parts в том же порядке (tests.rs:291–307,517–533). Master уже делает такой выбор в prompt.rs:184–196. Сервисный форк 489d2db3 строит Parts иначе (prompt.rs:115–120), поэтому вывод не переносится на его контракт автоматически.

### 18.32 · Обработка резервного запуска недостижима при смене контекста

**7 − 0 = 7** · Убрать без замены · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_local_ai.rs:1155–1160` · `slint-experiment/src/bin/overlay_host/settings_local_ai.rs:1165`

Контекст вызывает switch\_local\_model в settings\_local\_ai.rs:1126. Все возвраты в backend local\_ai.rs:1617–1685 дают TargetUnavailable, PortBusy, FailedToStart, Switched или RolledBack. Даже если эффективный rollback использует меньшую модель, наружу он возвращает RolledBack. FallbackStarted используется в restart\_llama\_server (1789, 1821) и нужен там, включая переключатель движка. Убрать только недостижимую запись настроек контекста.

### 06.26 · Внутри профиля Unknown ветка «не macOS» недостижима

**7 − 1 = 6** · Упростить · низкий риск.

`overlay-backend/src/local_ai.rs:2468–2474`

Оставить отдельный match для Unknown с литералом 99. Внутреннее cfg! на этой ветке повторяет условие входа: Unknown доходит до match только на macOS (overlay-backend/src/local\_ai.rs:2459-2475). Принудительный CPU попадает в первый блок с -ngl 0, а Unknown на остальных целях сохраняет автонастройку llama.cpp. Совпадает для штатных и пользовательских моделей.

### 06.27 · Сравнение с двумя точками после удаления всех конечных точек всегда ложно

**7 − 1 = 6** · Упростить · низкий риск.

`overlay-backend/src/local_ai.rs:3120–3124` · `overlay-backend/src/local_ai.rs:3271–3272`

После удаления всех конечных точек и пробелов строка не может оканчиваться точкой, значит сравнение с двумя точками всегда ложно. В проверке имён остаётся is\_dots\_spaces &amp;&amp; c != "."; в проверке ссылок сохраняется обработка настоящего .. по стеку, а также отказ для остальных компонентов из точек и пробелов (overlay-backend/src/local\_ai.rs:3114-3125,3258-3277). Действующие тесты этих условий остаются (overlay-backend/src/local\_ai/tests.rs:1766-1791, overlay-backend/src/local\_ai.rs:4166-4186).

### 18.04 · Повторная установка параметров снимков экрана при выборе локального ИИ

**6 − 0 = 6** · Убрать без замены · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_ai.rs:1114` · `slint-experiment/src/bin/overlay_host/settings_ai.rs:1154` · `slint-experiment/src/bin/overlay_host/settings_ai.rs:1170` · `slint-experiment/src/bin/overlay_host/settings_ai.rs:1172–1174`

Защита могла бы потребоваться при разных источниках доступности Vision. Для local settings\_vision.rs:28–40 и config.rs:908–917 дают ровно ai\_local\_vision, поскольку model\_state.rs:16–20 либо settings\_ai.rs:1084 уже выбрали local. Оба индекса получены из одного c в 1103–1115. Привязка vision-provider-index в settings\_panel.slint:3534–3538 сохраняет модель через selected, а повторные сеттеры передают те же значения. Отдельные local\_vision и vision\_available в 1169, 1171 нужны.

### 21.34 · Стоимость локального ответа повторно обнуляется в четырёх обработчиках

**6 − 0 = 6** · Убрать без замены · низкий риск.

`slint-experiment/src/bin/overlay_host/tile_ask.rs:781–782` · `slint-experiment/src/bin/overlay_host/tile_followup.rs:608–609` · `slint-experiment/src/bin/overlay_host/tile_followup.rs:856` · `slint-experiment/src/bin/overlay_host/tile_ptt.rs:457`

Несмотря на комментарий runtime.rs:1903–1904, единственный вызов FnOnce на :1908 получает уже обнулённую сумму с :1905. Во всех четырёх местах передаётся тот же флаг (tile\_ask.rs:820, tile\_followup.rs:636,883, tile\_ptt.rs:481). Это сохраняет и бесплатную подписку, определённую в ai/types.rs:62–64. Оставить обновление под блокировкой даже при нуле.

### 24.03 · Умножение количества пикселей защищено типами и лимитами

**9 − 3 = 6** · Упростить · низкий риск.

`slint-experiment/src/native/linux/screen.rs:320–322` · `slint-experiment/src/native/linux/screen.rs:406–408` · `slint-experiment/src/native/linux/screen.rs:413–415`

Внешние slurp и PPM проходят обязательные проверки на 314–319 и 400–411. Даже произведение двух произвольных u32 после повышения до u64 помещается в u64, а при пределах 32768 оно не больше 1073741824. До умножения на три число пикселей не больше 64000000, итог 192000000 помещается в 32- и 64-битный usize на Linux. Сохранить оба лимита, проверку ненулевых размеров и точной длины растра. Замена только трёх вычислений.

### 15.27 · Минимальное число записей уже доказывает наличие меток

**5 − 0 = 5** · Убрать без замены · низкий риск.

`overlay-backend/src/kb.rs:365–369`

Строки src/kb.rs:355–364 требуют строго положительное число записей с каждой из трёх точных меток. Любая потерянная метка нарушает соответствующий порог. Удаляемые contains не проверяют отсутствие лишних меток, так что в этом отношении покрытие тоже сохраняется.

### 33.17 · WSOLA дублирует гарантию положительного шага анализа

**5 − 0 = 5** · Убрать без замены · низкий риск.

`suflyor-wsola/src/wsola.rs:236–240`

У функции единственный путь к вычитанию двух usize и на нём overlap\_size строго меньше segment\_size (suflyor-wsola/src/wsola.rs:219–235). Между проверкой и вычитанием есть только возврат при коротком входе. Ни публичные process/process\_into, ни отдельная сборка библиотеки не делают второе условие достижимым (185–209).

### 07.13 · Принудительный CPU ещё раз проверяется после раннего возврата

**4 − 0 = 4** · Убрать без замены · низкий риск.

`overlay-backend/src/local_ai/hardware_profile.rs:391` · `overlay-backend/src/local_ai/hardware_profile.rs:395–397`

Сохранить ранний выход hardware\_profile.rs:327–329 до обращения к оборудованию. На 333 передаётся false, на 342 и 351 другое значение уже исключено. Помощник pub(super), все 15 вызовов в local\_ai/tests.rs:644–1836 также передают false. Удаление аргумента в существующих вызовах требует правок без новых строк.

### 09.19 · Четыре длинных префикса уже совпадают с короткими

**4 − 0 = 4** · Убрать без замены · низкий риск.

`overlay-backend/src/runtime/trigger_detect.rs:460–463`

Каждый из вариантов с «из » начинается с одного из сохраняемых префиксов на runtime/trigger\_detect.rs:456–459. После общей нормализации any(starts\_with) на 545–549 возвращает только булево значение. Обычный детектор, извлекатель каждой реплики и поиск последнего вопроса для контекста (23–25) получат те же результаты.

### 16.22 · После явного выключения режим проверяется как потенциально включённый

**5 − 1 = 4** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host_windows.rs:4399–4403`

На 4388–4390 false записывается и читается под одной блокировкой. config::save принимает &amp;Config (config.rs:1707–1709), а затем сопоставляется уже скопированный bool. Поэтому замена на ListeningOff сохраняет статус. На 4443 ветвление зависит от явно запрошенного режима и нужно.

### 17.16 · Начальная выдача палитры заведомо пуста

**4 − 0 = 4** · Убрать без замены · низкий риск.

`slint-experiment/src/bin/overlay_host/aux_windows/help_palette.rs:109–112`

\`kb::search("", 20)\` возвращает пустой вектор до \`all()\` (\`kb.rs:164–179\`), поэтому даже прогрева базы знаний здесь нет. Начальная модель пуста в \`ui/palette.slint:49\` и \`remote\_ui/generated.rs:3148–3155\`. Клавиатурный поиск сохраняется (\`help\_palette.rs:114–122\`). Пустой результат прописан в тесте \`kb.rs:421–426\` и сохранён в проверенных ветках форков 66b0de06, ba45f0ef, 489d2db3, 00fcf5c9, ddc855c8 и dbe22823.

### 33.18 · Внутренняя корреляция передаёт неиспользуемый ref\_sum2

**4 − 0 = 4** · Убрать без замены · низкий риск.

`suflyor-wsola/src/wsola.rs:446` · `suflyor-wsola/src/wsola.rs:954` · `suflyor-wsola/src/wsola.rs:973–974`

ref\_sum2 участвует в вычислении ref\_var один раз до цикла (suflyor-wsola/src/wsola.rs:425–428). У приватной функции один вызов (443–449). Внутри 951–976 этот аргумент только отбрасывается. Удалить передачу и параметр, оставив расчёт дисперсии и последовательность вычислений.

### 02.24 · Запасные ветки PTT macOS для отсутствующего контроллера недостижимы

**24 − 21 = 3** · Упростить · средний риск.

`overlay-backend/src/audio_macos.rs:527` · `overlay-backend/src/audio_macos.rs:535` · `overlay-backend/src/audio_macos.rs:544` · `overlay-backend/src/audio_macos.rs:553–559` · `overlay-backend/src/audio_macos.rs:566–573` · `overlay-backend/src/audio_macos.rs:579–584`

На каждом успешном выходе из match (audio\_macos.rs:527–546) ровно один нативный указатель ненулевой, а NULL и предварительный stop возвращают раньше. Локальный enum с двумя вариантами сохраняет выбор функции вместимости, чтения и освобождения. FFI и проверки входных указателей в C остаются (mic\_capture.m:249–252,286–289, system\_capture.m:414–420,455–462). Резерв для некорректной частоты на :548–552 сохраняется. Указатели на функции в проверке связывания остаются прежними (:1074–1082).

### 02.25 · Проверка нуля каналов системного моста повторяет действующие предусловия

**3 − 0 = 3** · Убрать без замены · низкий риск.

`overlay-backend/native/macos/system_capture.m:341–343`

Core Audio вызывает блок через AudioDeviceCreateIOProcIDWithBlock (system\_capture.m:288–294). Если ОС подаст NULL или ноль буферов, ранняя проверка :299–301 завершит блок. Второй аргумент минимума захвачен по значению на :264–285, к нему приводит формат с channels &gt; 0 (:228–243). Уведомление ОС меняет флаг маршрута (:87–98), текущий блок остаётся с исходным значением. Поэтому минимум положителен. Проверки числа и указателей буферов на :299–301,338–340,347–350 сохраняются.

### 03.07 · Лишняя отдельная проверка пустой строки перед распознаванием кодировки

**3 − 0 = 3** · Убрать без замены · низкий риск.

`overlay-backend/src/config/repair.rs:70–72`

Защиту от ложной починки текста сохраняют repair.rs:73–88. Для пустого входа оба any завершаются без обработки символов, has\_high=false и возврат происходит до выделения памяти. Проверку пустого входа в repair.rs:162–165 оставить.

### 09.20 · Извлекатель повторно отбрасывает заведомо непустые части

**3 − 0 = 3** · Убрать без замены · низкий риск.

`overlay-backend/src/runtime/trigger_detect.rs:588–590`

Обе операции push в split\_clauses предшествуют одинаковому условию !slice.trim().is\_empty() (runtime/trigger\_detect.rs:521–535). Единственный потребитель на 585–591 снова trim-ит ровно тот же неизменяемый &amp;str. Ни Unicode-пробелы, ни пустой хвост не делают повторную ветку достижимой. Обрезка на 587 нужна для результата.

### 10.17 · За время работы фильтра непустой PCM обязательно даёт хотя бы один блок

**3 − 0 = 3** · Убрать без замены · низкий риск.

`overlay-backend/src/stt.rs:703–705`

Пустой срез возвращает false до цикла. На всех выбранных через cfg вариантах аудио частота равна 16 000. chunks(3200) для любого непустого неизменяемого среза выдаёт минимум один элемент даже при длине меньше блока (overlay-backend/src/stt.rs:679-706, overlay-backend/src/lib.rs:10-25, overlay-backend/src/audio.rs:48, overlay-backend/src/audio\_macos.rs:46, overlay-backend/src/audio\_linux.rs:17, overlay-backend/src/audio\_unavailable.rs:21).

### 11.15 · Родитель .part создаётся повторно

**3 − 0 = 3** · Убрать без замены · низкий риск.

`overlay-backend/src/teratts_install.rs:227–229`

Для всех файлов закреплённого манифеста suflyor-teratts/manifest/teratts-v2.json и тестовых файлов overlay-backend/src/teratts\_install.rs:527–545 добавление .part к имени сохраняет родителя. Вызов 221–224 уже создал его с контекстом ошибки, дальше до скачивания файловых операций нет. У публичной тестовой точки install\_with возможен путь с завершающим слешем, но такой путь требует каталога в качестве конечного файла и не годится для рабочего переименования. Известные вызовы install\_with используют реальные файловые пути. Повторный mkdir лишь сужает окно гонки с внешним удалением.

### 12.29 · Проверки трёх YAML-значений выделяют память без необходимости

**7 − 4 = 3** · Упростить · низкий риск.

`overlay-backend/src/hermes_install.rs:308–310` · `overlay-backend/src/hermes_install.rs:333–334` · `overlay-backend/src/hermes_install.rs:581–582`

Все три среза ссылаются на normalized через lines, а правки строятся отдельно в replaces/inserts и out\_lines (overlay-backend/src/hermes\_install.rs:192-195,296-298,396-404,563-588). Для сравнения true/false, \[\] и is\_empty достаточно &amp;str. Владение возвращаемым ключом и новыми строками сохраняется.

### 16.07 · Ветка «поток занят» уже исключена до фоновой проверки

**3 − 0 = 3** · Убрать без замены · низкий риск.

`slint-experiment/src/bin/overlay_host_windows.rs:1625–1627`

Истинные session\_active и ложные use\_session\_stream заставляют возвратиться на 1606–1614 до spawn\_blocking. Оба bool захвачены по значению. Смена сеанса влияет на результат take, но не открывает эту ветку.

### 18.26 · Индекс провайдера повторно выставлен перед полной синхронизацией

**3 − 0 = 3** · Убрать без замены · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_local_ai.rs:3107–3109`

В settings\_local\_ai.rs:3099–3110 первый индекс получает та же форма с тем же снимком cfg, который тут же передаётся в refresh\_local\_engine\_state. Обновление скорости до записи индекса не читает его. В 2458–2462 это значение записывается для любого провайдера, а settings\_controller.rs:77–85 однозначно возвращает для local индекс 1. Сохранить выбранный индекс из общего обновления.

### 21.35 · Два обработчика повторно получают уже удерживаемое окно

**4 − 1 = 3** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/tile_followup.rs:478` · `slint-experiment/src/bin/overlay_host/tile_followup.rs:488` · `slint-experiment/src/bin/overlay_host/tile_followup.rs:731` · `slint-experiment/src/bin/overlay_host/tile_followup.rs:736`

После первого успешного upgrade на tile\_followup.rs:469,724 сильный дескриптор остаётся в области видимости. Проверка tile\_window.rs:129–131 только читает локальную таблицу. В удалённом интерфейсе тоже обычная слабая ссылка Rc (remote\_ui/generated.rs:13871–13877). Для блока повтора достаточно локального имени t.

### 23.22 · Две соседние проверки одинаково отбрасывают блок

**4 − 1 = 3** · Упростить · низкий риск.

`slint-experiment/src/slint_session.rs:907` · `slint-experiment/src/slint_session.rs:915–917`

В :881–906 оба флага сняты одновременно, источник уже учтён в mic\_muted. Между возвратами только комментарий о порядке фильтрации. Оставить один continue с paused \|\| mic\_muted до рекордера :918–927, сохранить комментарий и отдельную проверку после ожидания :928–937. Убираются три строки второго if, первая строка меняется.

### 24.04 · Проверка пустого токена повторяет условие разбора заголовка

**3 − 0 = 3** · Убрать без замены · низкий риск.

`slint-experiment/src/native/linux/screen.rs:358–360`

Входной &amp;\[u8\] неизменяем, а &amp;mut idx принадлежит одному вызову. В 330–347 остановка возможна только на конце или байте, который не является ASCII-пробелом и не равен #. EOF уже даёт Err на 351–352, поэтому 355–356 обязан продвинуться. Комментарий без перевода строки тоже заканчивается EOF. Проверка формата заголовка, граница растра и обработка строк с # сохраняются.

### 24.05 · Повторное чтение разрешённого адреса окна недостижимо

**3 − 0 = 3** · Убрать без замены · низкий риск.

`slint-experiment/src/native/linux/window.rs:134–136`

WINDOWS заперт одним mutex с 79 до выхода из with\_winit\_window. Старый Some возвращается на 89–90. Единственная запись нового Some до спорной проверки на 109–121 также немедленно возвращается. При вставке на 123–133 устанавливается None, а запись по уникальному заголовку лишь ниже, на 142. Сохранить очистку устаревших адресов, weak-владение и сопоставление 137–151. remote-ui выбирает другой модуль через native/mod.rs:27–34.

### 25.09 · Демонстрационный Markdown очищает накопители дважды и проверяет невозможный HR

**4 − 1 = 3** · Упростить · низкий риск.

`slint-experiment/src/bin/markdown_spike.rs:191` · `slint-experiment/src/bin/markdown_spike.rs:193–195`

У демо собственный парсер и собственные правила отображения. В markdown\_spike.rs:85–89,99,112,131 записываются только заголовки, абзац, код и пункт списка. Event::Rule сам добавляет строку HR (159–166). При пустом накопителе общая очистка на 198–199 даёт то же состояние, даже если lang остался непустым.

### 04.08 · Флаг начала дублирует наличие времени начала

**3 − 1 = 2** · Упростить · низкий риск.

`overlay-backend/src/journal/recovery.rs:59` · `overlay-backend/src/journal/recovery.rs:81` · `overlay-backend/src/journal/recovery.rs:139`

started\_unix\_ms присваивается только в ветке session\_start (journal/recovery.rs:79–85). Без отметки или при всех непрочитанных отметках выход даёт started\_unix\_ms? на 143. Сохранить проверку is\_none, чтобы повторный start со временем после испорченного start по-прежнему восстанавливался. Условия по stop и summary оставить.

### 05.11 · Короткие стоп-слова никогда не доходят до списка

**2 − 0 = 2** · Убрать без замены · низкий риск.

`overlay-backend/src/memory/candidates.rs:165` · `overlay-backend/src/memory/candidates.rs:169`

Даже после преобразования регистра совпавший с одним из двенадцати литералов токен содержит ровно три символа. При пороге 4 в candidates.rs:28,101 вычисление до единственного вызова is\_stopword не дойдёт. Общий STOPWORDS из normalize.rs:303–372 здесь не участвует.

### 05.43 · Переменная версии миграций вычисляется только для отброшенного результата

**5 − 3 = 2** · Упростить · низкий риск.

`overlay-backend/src/persistence/migrations.rs:31–32` · `overlay-backend/src/persistence/migrations.rs:36` · `overlay-backend/src/persistence/migrations.rs:50` · `overlay-backend/src/persistence/migrations.rs:52`

Модуль migrations закрыт на persistence/mod.rs:26. Оба вызова в sqlite\_store.rs:67,76 передают ошибку и отбрасывают успешное число. Версия проверяется через саму базу на 1087–1095. Возврат Result&lt;()&gt; позволяет убрать at, сохранив чтение current, порядок и запись версии в транзакции на migrations.rs:33–35,38–49.

### 10.20 · В многоголосой разметке проверяется индекс, полученный из того же среза

**3 − 1 = 2** · Упростить · низкий риск.

`overlay-backend/src/diarize.rs:558–560`

Индекс берётся из enumerate неизменяемого utts, переносится в окно без преобразования и всегда меньше длины того же среза. result создан ровно из utts.len(). Отсутствующие, повторяющиеся и отрицательные архивные метки могут менять набор и границы окон, но не диапазон индекса (overlay-backend/src/diarize.rs:436-453,555-562). Достаточно присваивания.

### 10.21 · Вызов Pyannote всегда имеет положительное число говорящих

**3 − 1 = 2** · Упростить · низкий риск.

`overlay-backend/src/diarize.rs:417–419`

У приватной run\_sidecar ровно два вызова. Один защищён num\_speakers &gt; 0, другой получает 2–6 от автоподбора, включая вход 0 из интерфейса (overlay-backend/src/diarize.rs:44-45,239-257,403-419). Отдельный CLI сохраняет возможность вызова без --num-speakers и собственное значение по умолчанию (suflyor-tts/src/diar.rs:64-98,149).

### 11.16 · Список стилей Tera сортируется второй раз

**4 − 2 = 2** · Упростить · низкий риск.

`overlay-backend/src/tts.rs:1186` · `overlay-backend/src/tts.rs:1195–1197`

BTreeSet уже сравнивает те же String по Ord и отдаёт их в этом порядке (overlay-backend/src/tts.rs:1183–1197). Пары style\_dp.npy и style\_ttl.npy по-прежнему сводятся к одному стилю. Сборка Vec прямо из итератора сохраняет индексы, по которым Settings подписывает и выбирает голос (settings\_controller.rs:2011–2026, settings\_voice.rs:120–128). Сортировка по переведённым подписям здесь не выполняется.

### 15.22 · Проверка двоеточия после узнавания строки псевдонимов

**9 − 7 = 2** · Упростить · низкий риск.

`overlay-backend/src/kb.rs:121–129`

Распознанный префикс aliases: уже содержит двоеточие. Проверка первых восьми байтов через get(..8) и eq\_ignore\_ascii\_case допускает тот же набор букв для этой метки, а затем гарантирует границу UTF-8 при срезе. Это сохраняет регистр метки, Unicode в хвосте и разбиение псевдонимов через запятую в src/kb.rs:119–132.

### 17.17 · Окно палитры повторно проверяется при сохранённой сильной ссылке

**3 − 1 = 2** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/aux_windows/help_palette.rs:184–186`

Первый \`upgrade\` создаёт сильный \`p\` в области видимости всего обработчика (\`help\_palette.rs:161–187\`). Получение метки и \`spawn\_content\_tile\` не перемещают \`p\` (\`help\_palette.rs:175–182\`, \`archive.rs:884–891\`). Даже скрытие окна не уничтожает этот handle. Достаточно \`let \_ = p.hide();\` на том же шаге, затем сбросить слот как сейчас.

### 19.38 · Значение качества сразу заменяется расчётом реальной модели

**2 − 0 = 2** · Убрать без замены · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_controller.rs:2382` · `slint-experiment/src/bin/overlay_host/settings_controller.rs:2424`

Непосредственно следующим вызовом обновляется качество по фактической модели с учётом пользовательского GGUF (settings\_local\_ai.rs:53–74). Первое присваивание способно даже временно показать другое значение. Вычисление effective\_managed\_model остаётся нужно для имени в settings\_controller.rs:2383–2386. QML использует индекс профиля и признак customActive (TabAiProviders.qml:16–17).

### 20.24 · Флаг локального распознавания создаётся и сразу отбрасывается

**6 − 4 = 2** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/status_copy.rs:24` · `slint-experiment/src/bin/overlay_host/status_copy.rs:26` · `slint-experiment/src/bin/overlay_host/status_copy.rs:28–31`

Второй элемент пары во всех ветках — литерал. Ни вызовы active\_stack\_label (overlay\_host\_windows.rs:861, 1174, settings\_controller.rs:1529), ни потребитель в BarPanel.qml:559 не получают его. Оставить возвращаемые строки и форматирование GigaAM. Отдельный ai\_local на status\_copy.rs:33, 51 влияет на название модели. Вызов форматирования GigaAM на 27 сохраняется.

### 30.18 · Проверка непустого кода внутри уже скрываемой панели

**2 − 0 = 2** · Убрать без замены · низкий риск.

`omarchy-plugin/settings/TabAiProviders.qml:562` · `omarchy-plugin/settings/TabScreenshots.qml:231`

В обеих вкладках видимый предок требует непустые URL и код из того же RemoteWindow.prop (TabAiProviders.qml:546–547, TabScreenshots.qml:215–216). Это покрывает штатный показ и очистку локального зеркала. При запоздавшем действии или прямом вызове Rust отдельно сверяет непустой аргумент с текущим кодом (settings\_ai.rs:1461–1468).

### 33.06 · Подтверждение CPAL повторно выставляет уже опубликованный флаг

**2 − 0 = 2** · Убрать без замены · низкий риск.

`suflyor-teratts/src/playback_macos.rs:180` · `suflyor-tts/src/playback_macos.rs:167`

Единственный путь к полученному Ok(Ok(())) отправляет Ok после Release-записи в тот же Arc (suflyor-tts/src/playback\_macos.rs:127–138,477–478, suflyor-teratts/src/playback\_macos.rs:140–151,486–487). Никто не сбрасывает флаг. Ранний ExitNotifier читает флаг в потоке рендера, и эту первую запись нужно оставить. Удаление только записей после recv\_timeout не влияет на этот сценарий, отказ запуска и тайм-аут.

### 03.08 · Два исхода чтения ключа дают одну и ту же пустую строку

**2 − 1 = 1** · Упростить · низкий риск.

`overlay-backend/src/config.rs:1222–1223`

credentials::read различает отсутствие записи и ошибку, но конкретный потребитель после этого сводит их к одной пустой строке (config.rs:1219–1224). В ветках нет своего журналирования или иной обработки. Объединение Ok(None) и Err(\_) сохраняет выбор ключа для прямых текстовых и F8-профилей (821–835,990–1004).

### 04.11 · Вторая проверка записи после закрытия следует из первой

**1 − 0 = 1** · Убрать без замены · низкий риск.

`overlay-backend/src/journal/tests.rs:182`

До shutdown тест пишет одну реплику «before» и сохраняет весь файл (journal/tests.rs:154–162). После попытки записи уже проверяется полное равенство (177–181). Оно обнаружит даже замену прежнего содержимого без слова after. Последний поиск подстроки отдельной гарантии закрытия не даёт.

### 04.34 · Длина результата уже проверена точным сравнением вектора

**1 − 0 = 1** · Убрать без замены · низкий риск.

`overlay-backend/src/session_audio.rs:415`

Сравнение masked с конкретным вектором в session\_audio.rs:414 уже требует ровно пять элементов. Отдельная проверка длины на 415 не может поймать регрессию, прошедшую первую проверку. Смысл про сохранение таймкодов можно указать у первого assert, проверку битой маски на 417–419 сохранить.

### 05.12 · Уже найденная тема ищется в тесте дважды

**1 − 0 = 1** · Убрать без замены · низкий риск.

`overlay-backend/src/memory/candidates.rs:248`

При отсутствии kubernetes сработает unwrap в candidates.rs:250–253. Между поисками список неизменен. Проверки отсутствия rust на 249 и частоты на 254 дают самостоятельные гарантии.

### 05.13 · Более длинный вариант фразы целиком покрыт коротким при проверке подстроки

**1 − 0 = 1** · Убрать без замены · низкий риск.

`overlay-backend/src/memory/context_builder.rs:30`

В context\_builder.rs:27–43 сравниваются подстроки в одном и том же тексте. Всякое «игнорируйте» уже содержит «игнорируй» с 29. Порядок и результат фильтра сохранятся.

### 07.14 · Ветка предельной оценки памяти не может получить ноль

**1 − 0 = 1** · Убрать без замены · низкий риск.

`overlay-backend/src/local_ai/model_choice.rs:242`

Наименьшая база в model\_choice.rs:235–239 равна 6144 МиБ. Допустимы лишь варианты перечислений, поправка на 105–123 не меньше −168, что проверено в tests.rs:953. Даже для стороннего вызова из 489d2db3, local\_ai\_rpc.rs:88,133, минимум составляет 5976. Оставить saturating\_add\_signed.

### 07.16 · Для режима Авто и 16K два одинаковых результата

**2 − 1 = 1** · Упростить · низкий риск.

`overlay-backend/src/local_ai/model_choice.rs:108` · `overlay-backend/src/local_ai/model_choice.rs:110`

Индексы и сохраняемые настройки Auto и K16 различаются на model\_choice.rs:57–101, их проверяет tests.rs:940–948. Совпадает только вычисление предела при любом профиле. Общая ветвь Auto \| K16 сохранит минимум с safe\_live, включая 8192 у Unknown.

### 07.18 · При поиске серверов отбрасывается порт, исключённый из списка

**3 − 2 = 1** · Упростить · низкий риск.

`overlay-backend/src/local_ai/running.rs:8` · `overlay-backend/src/local_ai/running.rs:117` · `overlay-backend/src/local_ai/running.rs:161`

Встроенный порт фиксирован на local\_ai.rs:128. Константа running.rs:46–55 не получает значений от сервера, а тест 157–162 отдельно ловит добавление занятого порта. Убрать фильтр и убрать LLAMA\_PORT из рабочего импорта, в тесте обратиться к нему через super::super. Проверки HTTP на 80–100 остаются.

### 07.19 · Обновитель дважды скрывает консоль одного процесса

**1 − 0 = 1** · Убрать без замены · низкий риск.

`overlay-backend/src/local_ai/strata_updates.rs:139`

Процесс запускается исключительно через spawn\_owned на strata\_updates.rs:140. local\_ai.rs:3857–3858 применяет тот же no\_window безусловно. На Windows это присваивание одинаковых флагов, на Unix пустая операция по download.rs:120–130. Список no\_window\_guard.rs:13–21 отдельный модуль обновителя не сканирует.

### 10.16 · Целые поля RTTM после разбиения не бывают пустыми

**1 − 0 = 1** · Убрать без замены · низкий риск.

`overlay-backend/src/nemotron_diar.rs:422`

Даже для повреждённого вывода нативного клиента split\_whitespace выдаёт только непустые поля. После проверки ровно десяти полей пустой fields\[7\] недостижим. Пропуск пробельных строк, проверка формата, чисел, времени и общего размера файла остаются (overlay-backend/src/nemotron\_diar.rs:391-425).

### 10.19 · Фильтр ключевых слов повторяет гарантию split\_whitespace

**1 − 0 = 1** · Убрать без замены · низкий риск.

`overlay-backend/src/stt.rs:1145`

split\_whitespace уже пропускает все пробельные разделители и пустые поля, включая соседние Unicode-пробелы. Фильтр не влияет на порядок, обработку пустого ввода и последующее резервирование места под ключи (overlay-backend/src/stt.rs:1143-1150,1167-1185,1480-1482).

### 12.09 · Две ветки входа Codex отправляют одно и то же событие

**1 − 0 = 1** · Убрать без замены · низкий риск.

`overlay-backend/src/codex_subscription.rs:494`

В device\_login обе ветви вызывают один и тот же notify(LoginEvent::Error) один раз (overlay-backend/src/codex\_subscription.rs:490-496). Отмена и успех сохраняют отдельную ветвь. Статус NotInstalled остаётся значимым в provider\_snapshot и disconnect (overlay-backend/src/codex\_subscription.rs:282-289,581-587), а интерфейс входа получает только LoginEvent::Error (slint-experiment/src/bin/overlay\_host/settings\_ai.rs:1263-1272).

### 12.10 · Проверка усилия рассуждения создаёт лишний Option

**5 − 4 = 1** · Упростить · низкий риск.

`overlay-backend/src/codex_subscription.rs:632–633` · `overlay-backend/src/codex_subscription.rs:1106` · `overlay-backend/src/codex_subscription.rs:1112` · `overlay-backend/src/codex_subscription.rs:1689`

Внутренняя проверка возвращает строку из списка или InvalidModel, ветви Ok(None) нет (overlay-backend/src/codex\_subscription.rs:1106-1114). Внешний Option остаётся после map/transpose. Нет значения при пропуске и пробелах, допустимое значение остаётся строкой, запрещённое прерывает запрос до запуска процесса (overlay-backend/src/codex\_subscription.rs:628-634,668-681). Меняется одно положительное сравнение, отрицательное сохраняется (overlay-backend/src/codex\_subscription.rs:1689-1693).

### 15.23 · У псевдонима с достаточной длиной есть хотя бы одно слово

**2 − 1 = 1** · Упростить · низкий риск.

`overlay-backend/src/kb.rs:268–269`

Опасность пустого all реальна для произвольной строки из пробелов. Здесь aliases закрыто, пропускается при сериализации и заполняется только после trim (src/kb.rs:44–48,67,123–126). Значение с четырьмя или более символами после этой подготовки содержит хотя бы одно слово. Прямой split\_whitespace().all с тем же поиском токенов равносилен и убирает Vec.

### 17.33 · После чтения существующей строки повторно проверяется непустота модели

**2 − 1 = 1** · Упростить · низкий риск.

`slint-experiment/src/bin/overlay_host/aux_windows/transcript.rs:247–248`

Та же \`Rc&lt;VecModel&gt;\` только что вернула строку для действительного индекса (\`transcript.rs:239–245\`), а \`set\_row\_data\` не меняет длину. Действия, поиск и голоса обновляют поля строк, а открытие другой встречи создаёт новый экземпляр на 1371 или 1408. Пустая модель выходит на 242. Поэтому во внутренней ветке можно оставить только \`all\`, сохраняя проверку доступа к каждой строке.

### 17.41 · Для читаемого поля проигрывателя подавлено предупреждение о мёртвом коде

**1 − 0 = 1** · Убрать без замены · низкий риск.

`slint-experiment/src/bin/overlay_host/transcript_player.rs:211`

\`load\_from\` непосредственно читает \`self.stream.mixer()\` (\`transcript\_player.rs:292–296\`) при запуске и перемотке (336,362) без условной компиляции. Поле нужно для устройства и микширования, атрибут \`allow(dead\_code)\` не влияет ни на один вызов. Удаляется только атрибут.

### 18.06 · Вторая проверка подписи модели следует из точного равенства

**1 − 0 = 1** · Убрать без замены · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_ai.rs:1995`

В settings\_ai.rs:57–59 подпись зависит только от display\_name. Для той же неизменной модели равенство gpt-clean в 1994 уже упадёт при появлении reasoning в тексте. Потребитель каталога и проверка точного названия остаются.

### 18.25 · Присваивание качества немедленно перекрывается обновлением формы

**1 − 0 = 1** · Убрать без замены · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_local_ai.rs:1180`

В settings\_local\_ai.rs:1180–1181 первое значение качества безусловно перекрывается в 73 расчётом по эффективной модели и custom GGUF. Предшествующий код 53–72 и settings\_model\_speed.rs:6–22 не читают свойство окна. Settings\_panel.slint:359–360 объявляет свойство без changed, а обновление выполняется синхронно в одном UI callback.

### 19.37 · Дважды сбрасывается занятость каталога Codex

**1 − 0 = 1** · Убрать без замены · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_controller.rs:2122`

И при входе по коду, и без него выполняется безусловный set\_codex\_models\_busy(false) в settings\_controller.rs:2151. Между присваиваниями нет чтения флага в контроллере. QML получает изменение свойства без обратного вызова смены провайдера (TabAiProviders.qml:38,510–543). Статическая проверка codex\_copy\_guard.rs:147–149 продолжит видеть сброс.

### 19.39 · Индекс провайдера задаётся повторно при заполнении формы

**1 − 0 = 1** · Убрать без замены · низкий риск.

`slint-experiment/src/bin/overlay_host/settings_controller.rs:2310`

Тот же индекс из того же read guard выставляет refresh\_local\_engine\_state (settings\_controller.rs:2317, settings\_local\_ai.rs:2459–2462,2498). До этого потребители в контроллере его не читают. В QML остаётся один пакет ai-provider-index (remote\_ui/generated.rs:4870–4872), поле в TabAiProviders.qml:13,369 сохраняет реакцию на реальное изменение.

### 22.17 · Загрузка неактивной плитки сбрасывается дважды

**1 − 0 = 1** · Убрать без замены · низкий риск.

`slint-experiment/src/bin/overlay_host/tile_copy.rs:726`

tile\_copy.rs:716–718 уже устанавливает false для всех неактивных плиток. Между записями меняются только подпись скорости и пауза, они не записывают speak-loading. В remote-ui generated.rs:13062–13079 у свойств разные ячейки и имена. Удаление 726 убирает вторую отправку одного значения из этой же итерации. Сброс паузы остаётся.

### 22.18 · Зажим скорости не меняет значения из цикла плитки

**1 − 0 = 1** · Убрать без замены · низкий риск.

`slint-experiment/src/bin/overlay_host/tile_copy.rs:831`

Единственный вызов приватного set\_speak\_speed\_percent получает next\_speak\_speed\_percent:821–828, который возвращает 100, 125, 150 или 200 даже при неожиданном входном значении. В b780a6fd и cshinoha 489d2db3 сохранился один такой вызов (tile\_copy.rs:914,1021 и 874,962). Настройки, Slint и QML не могут вызвать setter с произвольным процентом напрямую. Границы внутри общего движка TTS оставить.

### 25.17 · В строке Replay лишнее выделение и копия вида события

**4 − 3 = 1** · Упростить · низкий риск.

`slint-experiment/src/main.rs:151–152` · `slint-experiment/src/main.rs:156` · `slint-experiment/src/main.rs:160`

JSON Value живёт всю итерацию map (main.rs:147–161), поэтому заимствование вида достаточно для вызова accent\_for\_kind и конструирования SharedString. Тот же тип поля уже строится из &amp;str при создании чипов (125–129). Отсутствующий kind по-прежнему становится пустой строкой, порядок фильтрации и форматирование render\_event сохраняются.

### 27.08 · Проверка наличия кода повторяется внутри строки входа Codex

**1 − 0 = 1** · Убрать без замены · низкий риск.

`slint-experiment/ui/settings_panel.slint:3068`

Кнопку на 3068 охватывает условие непустых URL и кода (settings\_panel.slint:3052). Проверка перед записью в буфер в settings\_ai.rs сохраняется. codex\_copy\_guard.rs:19 действительно ищет точную строку, но после удаления здесь её всё ещё находит в F8 на 3773. При общем объединении двух блоков нужно либо сохранить этот guard, либо проверить сразу условие видимости и фактическую передачу кода.

### 27.11 · Vision дважды записывает текущий индекс одного комбобокса

**1 − 0 = 1** · Убрать без замены · низкий риск.

`slint-experiment/ui/settings_panel.slint:3536`

На 3534 SettingsComboBox связывает то же current-index с корнем через &lt;=&gt;, поэтому запись на 3536 присваивает уже прочитанное связанное значение. Вызов vision-provider-changed остаётся, как и возврат индекса из Rust при недоступном Same, отказе остановить MLX и выборе прямого API (settings\_vision.rs:77–84,107–111,131–134). QML обновляет свой индекс вручную отдельно.

### 32.05 · Шаблон функций с результатом void явно создаёт значение единичного типа

**1 − 0 = 1** · Убрать без замены · низкий риск.

`tools/remote-ui/generate.py:203`

В generate.py:191–204 PURE обрабатывается отдельно, прочие не-void исключены. Для 19 функций void из схемы тип на 49–52 равен (), он и так возвращается после send\_invoke. Пример в generated.rs:14642–14647. После изменения заново сгенерировать файл, как требует ci.yml:236. Сохранить возврат на generate.py:189 для обработчиков с bool (generated.rs:8420–8455).

### 37.03 · Три номера разделов настроек Gate 0B дают один результат

**6 − 5 = 1** · Упростить · низкий риск.

`experiments/macos-gate0b/src/capture.m:492–493` · `experiments/macos-gate0b/src/main.rs:57` · `experiments/macos-gate0b/src/main.rs:180` · `experiments/macos-gate0b/src/main.rs:186` · `experiments/macos-gate0b/src/main.rs:189`

Slint оставляет три отдельных действия (experiments/macos-gate0b/ui/gate0b.slint:111–115, 148–180). Все идут в один FFI-символ, который сразу отбрасывает число и открывает общий экран настроек (src/capture.m:492–512). build.rs:7–26 линкует .m как статический объект прототипа. Среди проверенных скриптов сборки, автоматических флагов и форков дополнительных потребителей этой сигнатуры не найдено. Пять строк заменяют подписи с обеих сторон и три вызова.

## Слабые или повторные тесты (28) · 246 стр.

### 04.10 · Два теста читают только выдуманную для тестов копию формата

**26 − 0 = 26** · Убрать без замены · низкий риск.

`overlay-backend/src/journal/tests.rs:765–774` · `overlay-backend/src/journal/tests.rs:776–782` · `overlay-backend/src/journal/tests.rs:784–792`

SessionStartOwned используется только в этих двух тестах и разбирает два вручную набранных JSON (journal/tests.rs:765–792). Переименование поля реального JournalEvent или ошибка парсера старого журнала их не затронет. Сохранить проверки сериализации 728–763 и старого журнала через действительный детектор 800–806,870–901. Это сохраняет проверку формата для внешнего читателя JSONL.

### 17.13 · Повторяется вся русская часть теста форматирования времени

**20 − 0 = 20** · Убрать без замены · низкий риск.

`slint-experiment/src/bin/overlay_host/aux_windows/archive.rs:1309–1328`

У четырёх русских проверок на \`archive.rs:1312–1327\` во втором тесте те же значения времени и идентификаторы, те же ожидаемые суффиксы и необработанный \`weird\` (\`archive.rs:1330–1349\`). Мутации приоритета времени, нулевого времени и МСК ловятся вторым тестом. Отдельного потребителя имени первого теста в скриптах и CI не найдено.

### 09.15 · Проверка F6 с пустой стенограммой перекрыта тестом видимого уведомления

**19 − 0 = 19** · Убрать без замены · низкий риск.

`overlay-backend/src/runtime/tests.rs:983–1001`

Оба теста попадают в runtime.rs:1578–1607 по last\_line=None с выключенной глубокой блокировкой. Изменение языка влияет лишь на текст плитки. runtime/tests.rs:1003–1033 проверяет None и плитку для обоих языков. Удаление уведомления ловит только сохраняемый тест, ошибочный Some ловят оба. Особый приоритет глубокой блокировки проверяется отдельно на 1035–1096.

### 11.09 · Тест установленности подставляет собственный статус вместо вызова кода

**16 − 0 = 16** · Убрать без замены · низкий риск.

`overlay-backend/src/teratts_install.rs:704–707` · `overlay-backend/src/teratts_install.rs:709–720`

Временный каталог существует и пуст. Для такого пути рабочая ветка без маркера возвращает Broken (overlay-backend/src/teratts\_install.rs:119–129), а самодельный помощник возвращает Missing и отбрасывает результат check\_dir. Замена реального installed\_state на константу не изменит этот тест. Сценарии переустановки на 816–894 проверяют отдельное поведение и сохраняют свою ценность.

### 04.06 · Три проверки московского времени целиком повторяются во втором тесте

**15 − 0 = 15** · Убрать без замены · низкий риск.

`overlay-backend/src/journal/tests.rs:20–34`

journal/tests.rs:20–34 и 36–46 передают одинаковые три значения, включая переход суток и отрицательную метку. В 36–46 проверяются те же точные строки с «МСК» и дополнительно английский суффикс. Первая функция даёт второй отчёт о том же отказе и не добавляет отдельного входа.

### 09.14 · Две проверки одного правила про нетехнические вопросы

**14 − 0 = 14** · Убрать без замены · низкий риск.

`overlay-backend/src/runtime/tests.rs:541–554`

В обоих тестах русский обычный режим, пустой фон и стенограмма, без коучинга. Погода меняет только user-текст (runtime/trigger\_detect.rs:68–137,145–164), который этот тест не читает. Удаление фразы «не про техническую» ломает и сохраняемую проверку runtime/tests.rs:445–467, а изменение обработки погоды ни один тест не различает.

### 15.19 · Тест тишины повторяет уже проверенное состояние часов

**14 − 0 = 14** · Убрать без замены · низкий риск.

`overlay-backend/src/health.rs:222–235`

У повторного теста нет отдельного признака тишины. В финале src/health.rs:215–219 оба времени имеют возраст 200 мс и проверяются те же два ok, остальные сигналы нулевые. Основание про тишину уже документировано в строках 118–124. Сохранённый тест ловит ошибку и при восстановлении микрофона.

### 03.20 · Проверка повреждённого JSON тестирует только библиотеку

**12 − 0 = 12** · Убрать без замены · низкий риск.

`overlay-backend/src/config/tests.rs:1468–1479`

Неверный синтаксис отклоняет serde\_json в config/tests.rs:1473–1478. Даже без обработки ошибки в load этот тест будет зелёным. Удаляется только прямая проверка библиотеки. Отклонение неверного типа поля, очистка текста ошибки и сохранение повреждённых байтов покрыты раздельно (config/tests.rs:1481–1489,532–555,503–530). Связка load с этими шагами данным тестом не проверяется.

### 07.29 · Повторный тест профиля с зарезервированной памятью не проверяет доступность моделей

**12 − 0 = 12** · Убрать без замены · низкий риск.

`overlay-backend/src/local_ai/tests.rs:1833–1844`

Профиль 16/31 проверяется на tests.rs:758–762, рекомендация для него на 681, индексы и имена на 1800–1810. В цикл 1840–1842 профиль не поступает. Запрет 26B в переключателе его не затронет. При удалении остаются все проверяемые связи, включая нормализацию при резервировании ОЗУ.

### 11.13 · Тест провода Base64 кодирует и декодирует сам

**11 − 0 = 11** · Убрать без замены · низкий риск.

`overlay-backend/src/tts.rs:1773–1783`

Обратимость многострочного UTF-8 проверена только на паре методов зависимости (overlay-backend/src/tts.rs:1773–1783). Замена обеих рабочих строк SPEAK:1259,1271 на строки с сырым текстом не изменит тест. Дочерний парсер Tera проверяется отдельно (suflyor-teratts/src/protocol.rs:207–232). Удаление этого теста сохраняет проверки настоящего разбора протокола.

### 04.05 · Проверка открытия сессии не открывает журнал

**10 − 0 = 10** · Убрать без замены · низкий риск.

`overlay-backend/src/journal/tests.rs:186–195`

journal/tests.rs:186–195 проверяет создание временного каталога, после чего меняет XDG\_CONFIG\_HOME для всего процесса. Ни Journal, ни путь из настройки не читаются даже на Unix. Отказ любого из методов открытия не повлияет на тест. Изолированный тест реального открытия с явным каталогом уже есть в 1054–1071, проверки записи с настоящим потоком остаются в 115–183.

### 05.34 · Два теста одинаково проверяют версию новой базы

**9 − 0 = 9** · Убрать без замены · низкий риск.

`overlay-backend/src/persistence/sqlite_store.rs:822–830`

В sqlite\_store.rs:1085–1096 создаётся такая же новая база в памяти, читается тот же PRAGMA и значение сравнивается с LATEST\_VERSION и с 6. Оба теста упадут при пропуске миграции. Отдельного открытия с диска или обновления старой схемы на 822–830 нет. В сборочных сценариях вызова по имени не найдено.

### 07.32 · Повторяются проверки размера и хеша новой версии 4B

**9 − 0 = 9** · Убрать без замены · низкий риск.

`overlay-backend/src/local_ai/tests.rs:1997–2005`

Проверку спецификации текущей 4B оставить на tests.rs:1926–1938. Там закреплены размер и хеш и по константам, и по точным значениям. Сравнение с отличающимся прежним числом следует из 1928,1937,2006. Сохранить прежний размер и действия со старым файлом на 2006–2062, особенно проверку отказа от дозагрузки.

### 10.27 · Отдельный тест повторяет проверку тех же постоянных ошибок HTTP

**8 − 0 = 8** · Убрать без замены · низкий риск.

`overlay-backend/src/stt.rs:1425–1432`

Старые формулировки могли бы проверять приём произвольного формата. В снимке приватный классификатор получает свежую ошибку transcribe\_once\_attempt, которая формирует STT HTTP с кодом без тела ответа. Сохраняемый тест покрывает все четыре кода и дополнительно временные отказы. Удаление любого из четырёх условий сломает этот тест. В сервисном форке тот же HTTP-обработчик также возвращает STT HTTP с кодом (overlay-backend/src/stt.rs:924-952,1013-1027,1306-1320,1425-1432, external/489d2db3/overlay-backend/src/stt.rs:1277).

### 15.26 · Один запрос на точный ключ проверяется дважды

**8 − 0 = 8** · Убрать без замены · низкий риск.

`overlay-backend/src/kb.rs:478–485`

Сценарий короткого запроса проверяет те же search("kubernetes", 5), наличие результата и ключ первой записи, что сохранённый src/kb.rs:389–398. Отдельная проверка границы длины остаётся обоснованной, вторая копия этого входа ничего к ней не добавляет.

### 07.30 · Тест слабого компьютера не доходит до проверки доступности модели

**7 − 0 = 7** · Убрать без замены · низкий риск.

`overlay-backend/src/local_ai/tests.rs:1824–1830`

Проверку 6/16 и отсутствия рекомендации сохранить на tests.rs:1819–1823. from\_index(2) уже закреплён на 1807, точное имя на 195 и 217–221 через model\_state.rs:453–454. У model\_choice.rs:152–175 нет параметра оборудования. Новый отказ при запуске эти строки не выявят.

### 25.07 · Проверка приватности повторяет полное сравнение результата

**6 − 0 = 6** · Убрать без замены · низкий риск.

`slint-experiment/src/app_state.rs:539–544`

Проверка на адрес — часть того же цикла с теми же входами. Все ожидаемые категории в app\_state.rs:478–524 свободны от трёх проверяемых фрагментов. Точное равенство на 535–538 уже упадёт на любой мутации, от которой падает contains на 539–544. Локализация на 528–534 остаётся проверенной. Проверяемые строки не образуют отдельного сценария для токена.

### 07.33 · Проверка обнаружения прежнего размера 4B повторена другим тестом

**5 − 0 = 5** · Убрать без замены · низкий риск.

`overlay-backend/src/local_ai/tests.rs:1960–1964`

Проверки отсутствия, недостающего байта и новой длины остаются на tests.rs:1949–1959. На 151–156 файл обнуляется перед сменой длины, local\_ai.rs:3486–3488 читает лишь текущую длину. Тот же прежний размер уже проверяется на tests.rs:2009–2018. Удаление поддержки старой длины по-прежнему вызовет отказ теста.

### 11.12 · Тест границ темпа проверяет стандартный clamp

**5 − 0 = 5** · Убрать без замены · низкий риск.

`overlay-backend/src/tts.rs:1719–1723`

Тест вызывает i32::clamp на двух литералах (overlay-backend/src/tts.rs:1719–1723). Мутация реального ограничения в Tts::spawn:1090, Tts::set\_rate:1351 или сериализации RATE:932–933 проходит. playback\_speed\_is\_protocol\_bounded на 1785–1795 вызывает рабочие функции и сохраняется.

### 15.43 · Две проверки зрения заново тестируют общий конструктор

**5 − 0 = 5** · Убрать без замены · низкий риск.

`overlay-backend/src/vision.rs:413–417`

OCR-вставка напрямую проверяет общий конструктор на другой непустой строке (src/vision.rs:413–417). Проверки фактической OCR-инструкции и JPEG с точным содержимым остаются. Синтетическую PNG-проверку :454–457 сохранить: она поймает потерю картинки для PNG, которую JPEG-тест :255–268 и запрос с пустой подсказкой :420–427 пропустят.

### 22.19 · Повторные утверждения о содержимом уже следуют из полного сравнения

**4 − 0 = 4** · Убрать без замены · низкий риск.

`slint-experiment/src/bin/overlay_host/tile_copy.rs:1281–1282` · `slint-experiment/src/bin/overlay_host/tile_copy.rs:1318–1319`

У test multi\_turn на 1277–1280 точная строка уже запрещает любые дополнительные реплики. У озвучки равенство с «ответ два» на 1317 не допускает ни вопроса, ни старого ответа. Мутации результатов, которые сломают удаляемые contains, уже ломают предыдущие assert\_eq. Проверку коллизии метки этот набор и сейчас не покрывает, см. 22.11.

### 24.13 · Проверки отдельных битов полностью следуют из сравнения стиля

**3 − 0 = 3** · Убрать без замены · низкий риск.

`slint-experiment/src/win32.rs:1043` · `slint-experiment/src/win32.rs:1071` · `slint-experiment/src/win32.rs:1075`

Ожидаемые маски на 1042,1070,1074 состоят из TOOLWINDOW и указанных независимых битов. Ни одна не содержит APPWINDOW. Если мутация сохраняет APPWINDOW после обработки, соответствующее полное равенство падает раньше отдельной проверки. Оставить все разные входы в тестах, включая false и голый APPWINDOW на 1046–1047.

### 11.11 · Проверка уникальности имён повторяет предыдущий подсчёт

**2 − 0 = 2** · Убрать без замены · низкий риск.

`overlay-backend/src/teratts_install.rs:804–805`

quarantine\_dirs обходит один уже неизменяемый временный каталог, читая имена самих записей (overlay-backend/src/teratts\_install.rs:733–742,795–803). После двух последовательных переносов два результата уже означают два разных имени. Фиксированное имя приводит к падению первого подсчёта или переноса. Проверку сохранности чужого каталога на 807–813 сохранить.

### 34.19 · Префикс и ASCII уже гарантированы точным литералом READY

**2 − 0 = 2** · Убрать без замены · низкий риск.

`suflyor-teratts/src/protocol.rs:313–314`

assert\_eq на 309–312 сравнивает READY с одним точным ASCII-литералом, поэтому любые изменения префикса или вставка Unicode уже ловятся им (suflyor-teratts/src/protocol.rs:301–314). Два дополнительных утверждения не распространяются на динамический список voices в to\_line (177–185). Тест внешнего разбора строки хостом (overlay-backend/src/tts.rs:1841–1867) и проверки остальных событий остаются.

### 12.19 · Слоты ключей второй раз проверяются на различие

**1 − 0 = 1** · Убрать без замены · низкий риск.

`overlay-backend/src/credentials.rs:237`

Каждое точное сравнение уже требует своего стабильного имени (overlay-backend/src/credentials.rs:235-236). Если два слота совпадут, одно из этих сравнений упадёт раньше assert\_ne. Сохраняются обе гарантии для ранее записанных именованных ключей.

### 15.14 · Повторена та же проверка внешнего движка

**1 − 0 = 1** · Убрать без замены · низкий риск.

`overlay-backend/src/deep_lock.rs:298`

В src/deep\_lock.rs:298 и :412 один и тот же чистый вызов для Ollama при активной блокировке. Сохранённая строка 412 обнаружит блокирование адреса. Проверки Strata и классификации конфигурации в первом тесте остаются.

### 17.34 · Одна проверка блокировки тестирует собственную инициализацию

**1 − 0 = 1** · Убрать без замены · низкий риск.

`slint-experiment/src/bin/overlay_host/aux_windows/transcript.rs:1532`

В \`transcript.rs:1532\` проверяется только результат \`AtomicBool::new(false)\`, до \`try\_acquire\_busy\`. Удаление одной строки сохраняет все свойства приложения: первый захват, отказ второго без сброса, освобождение и повторный захват (1534–1555). Мутация, пропускающая второй захват либо освобождающая его при отказе, падает на 1539 или 1540–1543.

### 23.28 · Проверка константы в тесте блокировки повторяет проверку политики токенов

**1 − 0 = 1** · Убрать без замены · низкий риск.

`slint-experiment/src/slint_session.rs:2199`

Если поменять только AUTO\_TILE\_MAX\_TOKENS на 4095, путь auto\_tile\_max\_tokens(false) на :233–237 нарушит assert на :2233 в том же модуле. Если функция перестанет использовать константу, проверка политики по-прежнему измерит фактический результат. Владение разрешением проверяется независимо :2186–2198.

## Обёртки без своей логики (6) · 26 стр.

### 14.13 · Промежуточный install\_in обслуживает один вызов и не подменяется тестами

**12 − 2 = 10** · Упростить · низкий риск.

`overlay-backend/src/mlx_install.rs:289` · `overlay-backend/src/mlx_install.rs:293–303`

Приватный macOS install\_in вызывается только из install и всегда получает curl\_download (mlx\_install.rs:280–303). Тесты подменяют загрузку в install\_model\_in напрямую (845,875–898,926–937,972–978). Форк 489d2db3 вызывает публичный install по RPC (external/489d2db3/suflyor-service/src/main.rs:1768–1785), а проверка macos\_settings\_guard.rs:438 следит за тем же публичным вызовом. Достаточно перенести поиск ID после получения data\_root и вызвать install\_model\_in. Порядок ошибок и подмена загрузчика сохраняются.

### 32.01 · Пустая обёртка отправки первого снимка окна

**5 − 1 = 4** · Упростить · низкий риск.

`slint-experiment/src/remote_ui/mod.rs:337–340` · `tools/remote-ui/generate.py:162`

RemoteBase публичен в Unix с remote-ui (src/lib.rs:17–18), но крейт не публикуется (Cargo.toml:10). Среди проверенных веток и выпусков все вызовы принадлежат генератору. Установщик поставляет бинарник (scripts/install-omarchy-plugin.sh:62–63). Сохранить register и inner.snapshot(), отправить через super::send из дочернего модуля (mod.rs:13,234–240). Обновить все 13 конструкторов генерацией, отдельно их не считать. Проверка в .github/workflows/ci.yml:234–238.

### 37.02 · Вход Gate 0B переадресуется через лишнюю Rust-функцию

**5 − 1 = 4** · Упростить · низкий риск.

`experiments/macos-gate0b/src/main.rs:21` · `experiments/macos-gate0b/src/main.rs:278–281`

В Gate 0B src/main.rs:16–25 главный вход уже выбирает платформу. На macOS функция macos::run доступна родителю, имеет ту же сигнатуру и вызывается без изменения аргументов или результата (:63, 278–281). Флаги автоматических проверок читаются внутри macos::run (:65–73). У приватной обёртки один вызывающий. Одной строкой можно заменить вызов на прямой.

### 08.19 · clean\_text повторяет html\_to\_text без дополнительной обработки

**5 − 2 = 3** · Упростить · низкий риск.

`overlay-backend/src/ai/tools.rs:294` · `overlay-backend/src/ai/tools.rs:304` · `overlay-backend/src/ai/tools.rs:528–530`

Приватная clean\_text передаёт фрагмент в html\_to\_text (tools.rs:528–530), без отдельного правила для выдачи. Оба вызова парсера (294,304) можно направить сразу в 478–526. Тесты 640–667 сохраняют проверки вывода и декодирования. В 0.38.1, master и 489d2db3 обёртка также приватна, дополнительных вызовов не найдено.

### 25.25 · Чтение числового поля f64 обёрнуто без политики

**4 − 1 = 3** · Упростить · низкий риск.

`slint-experiment/src/replay_backend.rs:157–159` · `slint-experiment/src/replay_backend.rs:174`

ev\_f64 приватна и имеет один вызов (replay\_backend.rs:157–159,174). В ней лишь get и as\_f64, а приоритет нового поля, чтение старого и ноль по умолчанию задаёт event\_cost\_usd на 170–175. Прямая цепочка сохраняет различие для отсутствующего поля, неверного типа и числовых значений. Остальные помощники по-прежнему используются.

### 02.26 · StreamState хранит только значение уже существующего StreamSnapshot

**8 − 6 = 2** · Упростить · низкий риск.

`overlay-backend/src/audio_metrics.rs:54–55` · `overlay-backend/src/audio_metrics.rs:61–62` · `overlay-backend/src/audio_metrics.rs:66` · `overlay-backend/src/audio_metrics.rs:78` · `overlay-backend/src/audio_metrics.rs:114–115`

Приватный StreamState (audio\_metrics.rs:54–55) не меняет значение, валидацию или порядок блокировок. Mutex&lt;StreamSnapshot&gt; сохраняет Default, обновление под блокировкой и восстановление после отравления (:59–79,110–116). Публичные методы и поля снимка нужны хосту и примеру (slint-experiment/src/bin/overlay\_host\_windows.rs:1941, overlay-backend/examples/audio\_capture\_probe.rs:172–193), их сигнатуры и структура сохраняются. В Debug исчезнет имя обёртки. Потребителей этого представления в снимке и проверенных форках не найдено.
