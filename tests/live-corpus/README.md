# Live regression corpus

Корпус для ручной проверки распознавания речи и реакции «Суфлёра» на вопросы.

## Как проверить интервью

1. Выберите тестовое видео и подготовьте `cases/<id>/ground-truth.json` по образцу ниже.
2. Запустите запись в «Суфлёре», воспроизведите видео с захватом системного звука и завершите сеанс.
3. Сравните распознанные фразы и решения о показе подсказок с эталоном. На Windows журнал сеанса обычно лежит в `%APPDATA%\suflyor\sessions`. В старой установке он может остаться в `%APPDATA%\overlay-mvp\sessions`.
4. Запишите пропущенные термины, вопросы и лишние срабатывания в локальный отчёт. Храните личные журналы вне репозитория.

Утилита `journal-eval` удалена вместе с прежним приложением на Tauri.
Пример отчёта ниже показывает, как сравнивать результаты вручную.

## Структура

```
tests/live-corpus/
├── README.md
└── cases/
    ├── example/                      ← reference schema
    │   └── ground-truth.json
    └── 001-<short-slug>/
        ├── ground-truth.json         ← что ожидаем от транскрипта/detector
        ├── source.md                 ← URL, описание, почему этот ролик
        └── runs/
            ├── 2026-05-24/
            │   └── report.md         ← пример обезличенного отчёта
            └── 2026-05-25/...
```

## Schema: ground-truth.json

См. `cases/example/ground-truth.json`. Поля:

| Поле | Тип | Описание |
|---|---|---|
| `case_id` | string | "001-k8s-basics" |
| `title` | string | "K8s основы — типовое интервью" |
| `source` | string? | URL источника (YouTube/файл) |
| `duration_sec` | u64? | Длина видео в секундах |
| `domain` | string[] | теги: ["kubernetes", "devops"] |
| `expected_terms` | object[] | Whisper-accuracy check |
| `expected_triggers` | object[] | Detector-recall check |
| `expected_quiet` | string[] | Detector-precision check (не должны триггерить) |
| `answer_quality_notes` | string? | Markdown-чеклист для ручной проверки качества ответов |

### `expected_terms[]`

```json
{
  "canonical": "kubernetes",
  "aliases": ["k8s", "кубер"]
}
```

Засчитайте термин, если `canonical` ИЛИ любой `alias` встретился (case-insensitive substring) в любой транскрибированной строке.

Если совпал только вариант из `aliases`, отметьте это отдельно.

### `expected_triggers[]`

```json
{
  "text_match": "что такое pod",
  "must_trigger": true
}
```

Найдите в журнале событие `detector_decision`, где поле `text` содержит
`text_match` без учёта регистра. Сравните `triggered` с `must_trigger`.
Если события нет, проверьте, попала ли фраза в `transcript_line`.
Отдельно отметьте отсутствующие в расшифровке фразы.

### `expected_quiet[]`

```json
["угу", "ну вот так", "конечно"]
```

Если такая фраза вызвала подсказку без вопроса, запишите её как ложное срабатывание.

## Пример отчёта прежней утилиты

```markdown
# Eval · `001-k8s-basics` — K8s основы

## Whisper accuracy
5/8 terms found (62%)
- ✅ `kubernetes` (exact)
- ⚠️ `kubectl` matched only as alias `кубктл`
- ❌ `statefulset` MISSING

## Detector recall
7/9 expected triggers fired (78%)
- ✅ "что такое pod" → triggered
- ❌ "deployment отличается" → MISSED (transcript: "А как деплоймент...")

## Detector precision
1 false-positive triggers (wasted AI calls)
- ⚠ quiet utterance `угу` triggered (text: "Угу, понял.")

## Session aggregates
- Duration: 10.0 min
- Transcript: 87 lines
- Detector: 8 triggered / 24 skipped
- AI: 8 requests · 8 responses · 0 errors
- Tiles spawned: 8
- Cost: $0.0214
```

## Когда добавлять новый кейс

- Термин, который распознаётся с ошибкой, добавьте в `expected_terms`.
- Пропущенный вопрос добавьте в `expected_triggers`.
- Фразу, на которую приложение зря показало подсказку, добавьте в `expected_quiet`.

## Импорт субтитров

Из корня репозитория можно импортировать один файл или каталог целиком.

```bash
python3 tests/live-corpus/tools/fetch-transcripts.py --from-file talk.vtt --video-id demo-1
python3 tests/live-corpus/tools/fetch-transcripts.py --from-dir subtitles
```

Поддерживаются VTT, SRT, текст с отметками времени из YouTube и JSON со
списком фрагментов с полями `start`, `duration`, `text`. Импортёр сохраняет
`transcript.txt` и `transcript.json` в `tests/live-corpus/cases/raw/<id>/`.
В режиме каталога имя файла без расширения становится идентификатором.
Индекс `manifest.json` пропускается.

Если в каталоге есть `talk.srt` и `talk.vtt`, импорт остановится до записи.
Импортируйте их отдельно с разными `--video-id`. Каждый идентификатор должен
быть именем одного подкаталога. Повторная загрузка тех же данных допустима.
Для замены данных выберите новое имя. Индекс сохраняет прежние записи и
пополняется успешно обработанными файлами.

Автономные проверки используют вымышленные данные во временных каталогах.

```bash
python3 -B -m unittest discover -s tests/live-corpus/tools
```
