# yandere — актуальный роадмап

Обновлено 05.12.2026 (CS2 build `14201`). Только текущий этап и дальнейшие задачи.
Статусы исходников, тестов и игры разделены. CS2 запускает и тестирует только He.

## Текущий этап — перенос movement из Celerity

- Источник: `C:\Users\dmitr\Downloads\AyuGram Desktop\celerity\src\features\movement\movement.cpp`.
- **Bhop:** перенесён `c_bhop::run`: на земле команда не меняется; в воздухе IN_JUMP очищается в native/protobuf button words и subtick-событиях. Прежний landing forecast, launch-grace и защёлка прыжка удалены. Autostrafe не менялся.
- **Jumpbug:** перенесён `c_jumpbug::run`: луч `velocity * 1/64 - (0,0,2)`, нормаль пола >= 0.7; duck при ожидаемом касании, jump на первом grounded-проходе после duck. Сохранены бинды и блокировка несовместимых move types; записи синхронизируются с protobuf backend.
- **Pixelsurf:** во всём указанном дереве Celerity реализации не найдено. Текущий Pixelsurf сохранён; перенос ожидает путь к исходнику от Него.
- Bhop и Jumpbug сами больше не включают принудительный BeforeCreateMove engine prediction; он сохранён для текущего Pixelsurf.
- **Совместимость bhop/strafe:** после Его сообщения о подтормаживании стрейф переведён на текущий post-CreateMove snapshot (земля/скорость/impulses вместе), как bhop. Перед публикацией повторно проверяются живой pawn и отсутствие FL_ONGROUND; на земле воздушная траектория не записывается. Добавлен `ground_guards` в диагностику. Регрессионный тест покрывает переходы air→ground и ground→air; 113 feature tests passed. Устранение подтормаживания в игре пока не подтверждено.
- **Проверки:** core 39 passed (проверка при переносе), feature 113 passed, 0 failed. Удалены тесты прежнего bhop-прогноза; добавлены проверки Celerity jumpbug ray/normal. Игровая приёмка портов ещё не выполнена.
- Каждый успешный билд автоматически копируется в `%USERPROFILE%\OneDrive\Desktop\yandere.exe`.
- Проверенные ранее исправления общего native trace ABI сохранены: `all_solid +0xBB`, начальный `fraction=1.0`, movement context сканируется динамически. Они больше не используются bhop.

- **Текущий билд:** `dist/yandere.exe` и `OneDrive\Desktop\yandere.exe`, SHA256 `1A5618109F57407A63ECEC7109FDA8CCDC6CC944F6E3810B47678300EC511E1F`, 25682432 bytes; копии совпали.

## Приоритеты

- [ ] Игровая приёмка Celerity Bhop и Jumpbug — по отдельности, затем вместе с autostrafe/AA.
- [ ] Получить расположение исходника Pixelsurf и перенести его.
- [ ] Проверить AntiAim/Camera/Aspect Ratio; текущий Pixelsurf требует отдельной приёмки.
- [ ] Затем `RunCommandTrial` и Solas `risebug`, `head_surf`, `texturebug`.

| Функция | Статус |
| --- | --- |
| Engine Prediction (`ClientSidePrediction`) | работает в игре (`pred=128/250..360`, билд `C7C81F05`) |
| Bhop (Celerity) | Rust-порт готов; ввод на земле сохранён, IN_JUMP очищается в воздухе; требуется игровая проверка |
| Autostrafe | работает (оставлен без изменений по запросу) |
| Pixelsurf | прежняя реализация сохранена; в указанном Celerity исходник не найден, нужен путь от Него |
| AntiAim + Camera isolation | разделение camera/model (Solas `camera_hold`) + `smooth_yaw` `35°/тик`; требуется игровая проверка |
| Predictive autostop | in dev |
| Airstop | on update |
| Jumpbug (Celerity) | Rust-порт ray-прогноза на тик + 2 units и состояния ducked; требуется игровая проверка |
| Edgebug | on rework |
| Movement recorder | on rework |
| Edgestop | on rework |
| Solas modules (`risebug`, `head_surf`, `texturebug`) | в очереди после бхопа (`RunCommandTrial` + 3 модуля на Rust) |
| Config system | on rework |
| Aspect ratio | on test; настройки в `Visuals → Camera / viewmodel` |
| Hit sound, effects, impacts | in dev |
| Kill effects and sounds | in dev |
| Bullet tracers | in dev |
| Weather | in dev |
| World material | in dev (`chams patched=0, preset_miss=442899` по логу) |

## Игровая приёмка текущего Celerity-порта

- [ ] **Bhop (Celerity):** удерживать прыжок на ровной поверхности 10 секунд; проверить повторные прыжки, отпускание кнопки и скорость. Затем повторить с autostrafe/AA. Диагностика: `hop_mode=celerity`, `hop_ground_passes`, `hop_air_clears`. Landing prediction для bhop удалён.
- [ ] **Pixelsurf:** получить исходник Celerity от Него, перенести и проверить удержание на поверхности без залезания на уступ и без дёрганья прицела.
- [ ] **AntiAim + Камера + Aspect Ratio:** подтвердить разделение camera/model в 1-м и 3-м лице, отсутствие резких скачков yaw, movement correction и `Aspect ratio` (`1.00 .. 2.50`).
- [ ] **Jumpbug:** отдельная игровая проверка текущей реализации.
- [ ] **Нативный 3D-инспект CS2:** проверить `MapItemPreviewPanel` через `capture_preview` (все оружия, ножи, перчатки, скины, `mouse_rotate`, DPI).
- [ ] **Auto Peek / Removals / Flash / HUD / Extensions:** игровая приёмка уже реализованных в исходниках фич.

## Автономность (single-file `.exe`) и Custom Models & Skins

- [ ] **Кросс-машинная приёмка `yandere.exe`:** чистый запуск на другом ПК без Rust/Visual Studio/SDK, локальных дампов и `.bin` (динамический Steam/VPK, `weapon_finishes` напрямую из VPK, нативный 3D-инспект, структура очищена от `beta/`).
- [ ] **Custom Models & Skins (рантайм-сканирование без встроенных тяжёлых ассетов):**
  - Папки игры: `csgo/yandere/models/agents/`, `csgo/yandere/models/weapons/`, `csgo/yandere/skins/` (пустые/отсутствующие = пустые списки без ошибок).
  - Кастомные агенты и оружие (viewmodel/worldmodel) + кнопка **Refresh**.
  - Кастомные скины (Workshop и сторонние) в Inventory Changer с парсингом материалов/текстур на лету.

## Дальнейшие задачи

### Combat & Movement
- [ ] **Predictive / Edge Quick Stop:** торможение под выстрел с учётом края, peek, braking distance и будущей точности; совместимость с bhop/strafe/AA/scope.
- [ ] **Movement rework:** доработка jumpbug, edgebug, edgestop, pixelsurf (закончить native player-bbox/hull ABI и start-solid semantics), airstop.
- [ ] **Backtrack / Selftrack / Extrapolation:** согласованные historical bones/poses и серверное принятие; полноценный native prediction/rollback и physics parity.
- [ ] **Legit / Misc backend:** autostop, autoscope, quickpeek, duckpeek, fast-ladder, slow walk, auto revolver.

### Visuals, World & Chams
- [ ] **World / Static Props / Dynamic Props / Chams (`src/feature/src/world/materials/`):** починить `chams patched=0 / preset_miss` по логу, проверить world/static/dynamic/players/viewmodel и отсутствие артефактов на skybox/glass/water.
- [ ] **Weapons / Grenades / Bomb / Fire area:** dropped weapons, таймеры гранат, C4 (timer/site/defuse), grenade trajectory + prediction; игровая приёмка `C_Inferno` fire area.
- [ ] **Particles & Effects:** bullet tracers (в т.ч. стиль Yandere), bullet impacts, кровь, декали, smoke (remove/transparency/color/radius), molotov/inferno, muzzle flash, explosion particles; погода/lightning.
- [ ] **Local / Viewmodel / HUD:** viewmodel chams, no visual recoil, hitmarkers + damage numbers, kill effects/sounds, spectator list с аватарами, radar, thirdperson hull sweep.

### Misc & Automation
- [ ] **Clantag** (static/animated/spam с восстановлением), **Vote Revealer**, **Chat Spammer** & **Kill Say**, **Auto Accept / Auto Disconnect / Auto Abandon**, **Hit Sound** (custom files, async load).
- [ ] **Recorder / Config / Lifecycle:** доработка movement recorder (tick gaps, map mismatch, pause/seek/step/scrub, сохранение маршрута), миграции профилей, стабильность arena ownership и повторная загрузка без утечек.
