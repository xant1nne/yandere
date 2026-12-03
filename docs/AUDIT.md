# yandere — технический аудит проекта (build 14201)

## Chams menu / inspect finish assets

Итоговый EXE собран успешно и заменён в обеих Desktop-папках; SHA256 совпадает с dist. Runtime finish pack SHA256 EF68AE1134171BDC0049341C54D1405118B37DC6584275BE67260B338E691FD2 совпадает с восстановленным source pack. Игра не запускалась.

Finish import завершён: 329 native-UV textures, 128749951 bytes; generated INDEX семантически совпадает со всеми 329 текущими entries. Пакет восстановлен в resources/assets и runtime temp yandere/assets. Отдельный integration test проверяет contiguous ranges/file size и декодирует начало/середину/конец пакета; model test дополнительно требует paintable primitives у выбранных weapon meshes. Workspace: 162 passed, 0 failed, 3 ignored (target/inspect-layout-workspace-tests.log); финальные menu tests: 6 passed. Pack/model tests и release: target/inspect-finish-pack-tests.log, target/inspect-paintable-tests.log, target/inspect-final-build.log. Визуальный результат в игре ещё не проверен. Процедурные finish/wear/seed не запекаются этим imported-texture preview.

Новая навигация inspect: landing Skins содержит полноширинный каталог оружия без автоматического agent/model viewport. Inspect открывает только явный card click; persisted skins_browsing больше не восстанавливает страницу, закрытие меню/смена вкладки сбрасывают её. Preview область увеличена; под ней расположены поиск/options/sort/apply и одна прокручиваемая строка покрытий. Фильтрация всегда по compatible выбранного weapon definition; режим All удалён. Розовая тема сохраняется. Retry/assets и управление поворотом/zoom сохранены. Шесть panel tests прошли (target/inspect-final-menu-tests.log), включая отсутствие auto-open после профиля/закрытия и отдельные browse/apply/back действия.

Исправлен пропуск активных chams controls: Players → правая колонка → Chams. Выбор восьми targets (enemy/team/local, viewmodel weapon/arms, три ragdoll-группы), master и secondary/primary/overlay с 20 material IDs и RGBA пишут напрямую visual.chams, без inactive UI mirror. Панель прокручивается стандартным child scrollbar. Menu regression 5 passed (target/chams-menu-tests.log), release target/chams-menu-build.log, Desktop copies сверены.

Inspect: weapon_finishes.bin отсутствовал во всех ожидаемых местах, а resolver не проверял текущую resources/assets директорию. Renderer молча заменял paint на 0, показывая базовую модель вместо выбранного покрытия. Добавлен manifest-dir resolver и явное unavailable сообщение для отсутствующего/неподдерживаемого finish. Native-UV texture pack восстанавливается через существующий tools/import_weapon_finishes.mjs из локального VPK; процедурные покрытия этим renderer не рассчитываются.

## Command latency / remote bhop

Проверки: core 27 + feature 66 passed (target/command-latency-final-tests.log), release success (target/command-latency-build.log). Обе Desktop-копии обновлены, SHA256 совпадает с dist. Игра не запускалась; новая runtime проверка не выполнена.

В последнем матче allow_writes=true, crc_skipped=0 сохранялись; это не подтверждает отключение write gate на удалённом сервере. CRC accounted до 0.84–0.89 s за окно около 2 s при ~130–150 callbacks. Private read_command вызывал memory::read_unchecked, который фактически делал ReadProcessMemory на каждое поле. Теперь entry base проверяется OS copy в unsafe from_raw, а приватные чтения engine-owned command/PB на живом callback используют read_unaligned; callback lifetime обязателен. General entity/global readers не менялись. Ускорение/новое время callback в игре пока не измерены.

Добавлен press_button: held + changed transition синхронизируются в CUserCmd и CInButtonStatePB, сторонние buttons/scroll не меняются. Наземный bhop и landing jumpbug используют fresh press вместо held-only set_button. Regression проверяет оба набора button words и сохранение других кнопок. Это исправляет command encoding, но само по себе не подтверждает серверное принятие прыжка и не устраняет правила движения сервера.

## Live match: ESP/aim без игроков

Проверки исправления: core 26 + feature 66 passed (target/entity-chunks-tests.log); после уточнения combat status повторно feature 66 passed (target/entity-chunks-final-feature-tests.log). Release успешно собран (target/entity-chunks-final-build.log), обе Desktop-копии обновлены и сверены по SHA256. Повторная игровая проверка отсутствует: при заключительном read-only probe процесс cs2 уже отсутствовал; агент игру не закрывал/не запускал.

Текущий Desktop log показал valid=true, players=0 при работающем HUD и entity entries около 180. Read-only out-of-process probe работающего CS2 (без инъекции/записей) подтвердил живые кандидаты в слотах 535/543, stride 0x70; stride 0x78 их не находил. EntityList::iterate обрезал обход значением system+0x270 ниже этих слотов. Прежнее утверждение, что +0x270 является достоверным highest slot, опровергнуто этой проверкой.

Итератор заменён обходом allocated chunk pointers с одним ReadProcessMemory на chunk (512×0x70 bytes), bounded 32768 entries; нулевые/нечитаемые chunks пропускаются. Регрессионный тест сохраняет игроков 535/543 вне прежней границы. Legit evaluation снова публикует актуальный reason вместо оставшегося старого menu/focus status. Игра и загруженная DLL не модифицировались; новая сборка требует следующей загрузки, текущий match не перезапускался.

## Chams: перенос из локального wallbang-main

Проверки переноса: workspace/all-targets 160 passed, 0 failed, 2 ignored (target/chams-workspace-tests.log); отдельный beta backend после финального уточнения world/chams initialization — 14 passed (target/chams-beta-tests.log). Release success, loader PE/TLS validation пройдена (target/chams-build.log); Desktop EXE обновлены и сверены с dist по SHA256. Игра не запускалась.

Перенесены 20 KV3 definitions в beta/src/chams_materials.rs с теми же material IDs меню. Новый beta/src/chams.rs подключён к существующему verified GeneratePrimitives hook; отдельный конфликтующий detour не добавлен. Настройки visual.chams теперь доходят до native player/viewmodel rendering независимо от world_material. Поддержаны enemy/team/local, три ragdoll-группы, C_CS2HudModelArms и C_CS2HudModelWeapon. Native material creation выполняется в host render sync, вне GeneratePrimitives; callback только читает готовые handles.

Слои secondary → primary → overlay. Overlay-only сохраняет исходную геометрию; новые примитивы получают выбранный material, mode-specific material и полный RGBA. Изменяются только appended primitives совпадающего scene object в fixed/overflow/duplicate output. Overlay получает DRAW_LAST и saturating draw_order increment; отдельный глобальный SortPrimitives hook из reference не перенесён без подтверждённого текущего ABI. Scene original-material bit восстанавливается scoped guard. Отсутствующий shader/material/mode даёт исходный draw вместо исчезнувшей модели. Старые RVA reference не использованы; parent hook/material API сохраняют build gate 14201. Class identity chain дополнительно проверяется чтением ожидаемого schema class name до выбора preset.

Ограничения: dropped-item presets отсутствуют в текущей ChamsSettings и этим переносом не добавлены; thirdperson attachment fallback и native preview alias reference пока не подключены. Материалы (iz) выбираются отдельными IDs, как в reference. Диагностика: chams active/materials/patched. Живой игровой кадр, shader availability и наложение overlay ещё не проверены. Тесты/сборка записываются в target/chams-*.log.

## Legit smooth / trigger / bhop: последний проход

Дополнительный reference-проход: C:/Users/dmitr/Downloads/neverlose/neverlose. Weather использует те же embedded particle paths и shader hashes; исправлено сохранение wind rotation при переходе к нулевому wind — теперь native transform получает identity quaternion. OverrideView снимает input view до original camera construction. Jumpbug удаляет прыжок перед duck и stale duck/jump события при landing, публикует fresh timed press. Проверка: target/reference-followup-tests.log — 66 passed; release target/reference-followup-build.log. Эти изменения ещё не проверены в игре.

Для air_strafe/jump_bug поиск reference src обнаружил config/menu, но не runtime implementation. Chams найден в cheat/render/chams: отдельный renderer/mesh/material pipeline; полный перенос пока не сделан. Старые RVA из reference не переносились.

Smooth заменён с доли ошибки за callback на exponential response по elapsed time, с ограничением общей угловой скорости. Сохранён приоритет текущей доступной цели; Legit aim больше не прерывается readiness/collision-HC фильтрами Rage. Trigger acquisition delay начинается до HC и не сбрасывается при временно низком HC; потеря/смена прямой цели по-прежнему сбрасывает таймер. HC вычисляется после delay/readiness. Bhop на земле публикует свежий jump press с held fallback; dead/ladder/noclip исключены. Предсказанный jump time ограничен значением меньше 1. Strafe сохраняет выбранную сторону внутри восьми подшагов вместо принудительного чередования.

Проверки: 66 feature tests passed (target/legit-smooth-tests.log), release success (target/legit-smooth-build.log). Проверены монотонность, ограничение шага и совпадение response при 64/128 callbacks в секунду. Изменения движения/AA требуют отдельного игрового теста; идеальный bhop и отсутствие рывков не подтверждены.

Дата аудита: `03.12.2026`. Актуальное состояние и новые находки — в разделе ниже; последующие старые разделы сохраняют историю проверок и могут описывать уже заменённые решения.

## Актуальный повторный аудит: мёртвые пути и неподключённые возможности

### Статус после очистки исходников

Проверка текущей очистки: **150 passed, 0 failed, 2 ignored**, `target/dead-cleanup-final-tests.log`. Release: `target/dead-cleanup-build.log`, 25338368 байт. Оба Desktop EXE обновлены и сверены по SHA256: `49846AB1229A70E41FC5A7A0735DAABF4F4DB31A977A01908AB032CE02ADA773`. Игровой запуск в этом проходе не выполнялся.

Таблица D01–D10 ниже сохраняет доказательства **до очистки**. В текущих исходниках выполнено:

- **D01:** удалены девять корней старого меню и два зависимых helper. Активный HUD (`place_hud`, `draw_hud_widgets`) сохранён. Удалены 22 осиротевшие константы, четыре поля Menu и неиспользуемые импорты.
- **D02:** Legit возвращён в обе навигации; принудительный переход tab 1 → Players удалён. Regression test проверяет оба способа навигации и фактический dispatch панели.
- **D03:** активная Legit-панель содержит только enable/aimbot, weapon group, FOV, smoothing и hitboxes. RCS, trigger, autowall/min damage, autostop/autoscope и FOV visualization убраны из неё как неподключённые controls. Старые сериализуемые поля Settings сохранены для профилей. **Отсутствующие backend при этом не реализованы**; seed-trigger/quickpeek/duckpeek/fast-ladder/slowwalk также остаются зарезервированными полями, а не готовыми возможностями.
- **D04/D06:** удалены `local_effects.rs` и `mindamage.rs` вместе с module exports; вызываемые live `hide_shots` и `Ballistics::damage` сохранены.
- **D05/D07:** старые autowall и radius-HC модули ограничены `cfg(test)`. Старые math HC/sample helpers также test-only. Live HC/damage/trace не переключались на эти модели. Реальный autowall остаётся отдельной незавершённой задачей.
- **D08:** удалены `target::select`, `silent::angles_for`, `extrapolate`, `interpolate`. `History::record/len` и `LagWindow` ограничены тестовой сборкой; `record_identity/select_tick`, `predict_player`, point-FOV и live spread-direction сохранены.
- **D09:** каталог автоматических Lua-событий содержит только `render` и `shutdown`; `LUA-API.md` обновлён. Пользовательская подписка/ручной `events.Fire` не ограничиваются этим каталогом. Новые native emitters не добавлялись.
- **D10:** снят blanket `allow(dead_code)` с `impl Menu`, исправлены устаревшие комментарии активного dispatch, удалены неиспользуемая FFI-декларация `WriteProcessMemory` и вычисление border. Предупреждения vendor/linker не маскируются новыми suppressions.

Очистка не является подтверждением устранения игрового зависания, AA jitter или принятия Rage shots. Новые результаты проверок и release фиксируются ниже после завершения.

В первоначальном статическом проходе проверены текстовые ссылки в 130 Rust-файлах `src/` и `loader/src/`, активный dispatch меню, вызовы combat и Lua events. Результат подсчёта ссылок до очистки: `target/dead-path-reference-check.json`. Это статическая проверка репозитория: отсутствие caller здесь не доказывает отсутствие внешнего потребителя публичного Rust API и не является измерением экономии FPS. Отдельно проверялись вызовы через регистрацию callbacks; native hooks и Lua API не объявлялись мёртвыми по одному отсутствию `name(...)`.

В предыдущем статическом проходе изменялась документация. Последний полный прогон до него: **149 passed, 0 failed, 2 ignored**, `target/menu-bhop-workspace-tests.log`; затем отдельные финальные проверки click latch (**6 passed**) и optional CRC messages (**1 passed**). Последняя release-сборка: `target/menu-bhop-build.log`, `dist/yandere.exe`, 25 339 904 байт; копии на обоих Desktop проверены ранее. Новых runtime-подтверждений исправления bhop freeze, AA или Rage этот аудит не добавляет.

| ID | Приоритет | Находка и доказательство | Что делать |
|---|---|---|---|
| D01 | P2 | Девять корневых методов старого меню имеют только определение: `draw_sidebar`, `draw_ragebot_legacy`, `draw_legitbot_legacy`, `draw_players`, `draw_esp_preview`, `draw_world`, `draw_skins`, `draw_misc`, `draw_unavailable`. `draw_chams_cfg` вызывается только из старого `draw_players`; `draw_weapon_silhouette` — только из старого `draw_skins`. Активная цепочка — `frame → draw_menu_internal → draw_content_v2 → *_real/draw_ragebot/draw_config`. | Удалять корни вместе с зависимым старым UI после сверки активных controls и профилей; не подключать старые панели ради использования кода. |
| D02 | P2 | `draw_legitbot` существует и указан в match dispatch, но обе навигации используют `[0,2,3,4,5,6]`, а `draw_menu_internal` переводит `tab == 1` на `2`. Обычный UI-путь к панели отсутствует. Это недостижимая панель, а не доказательство отсутствия всего Legit backend: он может включаться профилем. | Либо вернуть согласованную навигацию с поддерживаемыми controls, либо убрать неиспользуемую панель. Сначала разобрать D03. |
| D03 | P2 | Настройки `rcs/rcs_min/rcs_max`, `triggerbot`, `autostop`, `autoscope`, `give_me_your_seed`, `quickpeek`, `duckpeek`, `fast_ladder`, `slowwalk` не имеют найденных runtime-чтений в feature-слое. Часть показывается только в старом/недоступном UI, часть хранится в профиле. У Legit также не подключены UI `autowall/min_damage`: `combat::evaluate` использует для него фиксированные HC=60 и min damage=1. | Составить явную матрицу «профиль → активный control → runtime reader». Не показывать неподключённые опции как готовые; не ломать загрузку старых профилей при очистке. |
| D04 | P3 | `combat/local_effects.rs`: `build`, `should_hide`, `LocalEffectMask` не имеют внешних потребителей. Есть только `pub mod local_effects`. Нативное подавление эффектов отсутствует. | Кандидат на удаление модуля и его export. Не путать с отдельным активным экспериментальным `hide_shots::after_rage_shot`. |
| D05 | P2 | `combat/autowall.rs::damage` тестирует переданную последовательность слоёв, но runtime не создаёт такой путь и не вызывает функцию. Активный Rage делает прямую проверку видимости и `weapon.ballistics.damage`; прохождение стены из наличия этого файла не следует. | Для autowall нужна проверенная цепочка материалов/penetration. До подключения считать математической заготовкой, а не работающей функцией. |
| D06 | P3 | `combat/mindamage.rs::{damage,lethal}` не имеют runtime callers; используется `math::Ballistics::damage`. Старый helper содержит отдельную приближённую формулу, которой действующий Rage не пользуется. | Удалить дублирующую модель либо оставить явно изолированной; не направлять live damage в этот helper. |
| D07 | P3 | `combat/hitchance.rs::roll` и старый `math::hitchance`/связанный sample-путь не подключены к live evaluation; часть вызывается только тестами. Live вызывает `math::entity_hitchance` с native spread offsets и collision AABB. | Отделить тестовую/совместимую модель от live пути. Старые тесты не подтверждают selected-hitbox/server HC. |
| D08 | P3 | Только определения у `target::select`, `silent::angles_for`, `extrapolation::{extrapolate,interpolate}`. Активны другие функции: `target::score/within_fov`, `angle_to_point`, `predict_player`. `History::record/len` и `LagWindow::valid_record` используются тестовыми/изолированными путями; активный `History::record_identity/select_tick` — история для прогнозирования, не готовый server rewind. | Кандидаты на точечную очистку после проверки API/test callers. Не удалять активный History/prediction целиком и не объявлять backtrack законченным. |
| D09 | P2 | В `lua/events.rs::KNOWN_EVENTS` перечислены `input_poll`, `pre_movement`, `post_movement`, `createmove`, `player_sound`, но native emitters этих пяти имён в репозитории не найдены. Найдены `render` в app и `shutdown` в Runtime. Lua `events.Fire` может вручную отправить любое имя, поэтому регистрация работает, но автоматическое игровое событие не подключено. | Исправить контракт `LUA-API.md`/known events либо подключать emitters с учётом потоков и ограничений времени Lua. Не вызывать Lua из игрового callback без проектирования синхронизации. |
| D10 | P3 | `#[allow(dead_code)]` стоит на всём `impl Menu`, скрывая предупреждения и для новых методов. Рядом устаревшие комментарии: «Menu shell only», «No skin backend yet», «Anti-aim … not implemented» при наличии активных backend/controls. | После очистки сузить suppressions до конкретных исключений и актуализировать комментарии. Успешный build сейчас не служит проверкой отсутствия dead paths. |

### Проверенные исключения и пределы вывода

- `place_hud` и `draw_hud_widgets` **живые**, несмотря на `#[allow(dead_code)]`: у `place_hud` найдены четыре вызова из активного HUD. Они исключены из списка кандидатов.
- `prediction_bhop` читается в `movement/impls.rs`; её нельзя объявлять неподключённой по отсутствию отдельного модуля.
- Native `CreateMove`, `AutoMakeUserCmd`, camera hooks и game-event callbacks зарегистрированы через адреса; это не мёртвые функции.
- `local_effects` не выполняется и сам по себе не объясняет 10-секундный фриз. Недостижимый private UI-код также нельзя объявить причиной лагов без измерения.
- По последнему разобранному игровому логу при bhop встречались `CRC backend unavailable`, `changed=0`, `move_avg=0`, FPS≈9. В следующей сборке добавлены optional-message factories, idle/menu bypass и original CreateMove timing; устранение зависания ещё не подтверждено игровым прогоном.
- Стрейфер сейчас — planner на команду с двумя yaw-frame subtick-событиями в quantized режиме и fallback. Это **не** полная многоподшаговая engine prediction.

### Воспроизведение статической проверки

`rg -n 'local_effects|autowall::|mindamage::|hitchance::|target::select|angles_for' src loader --glob '*.rs'`

`rg -n 'pre_movement|post_movement|input_poll|player_sound|"createmove"' src --glob '*.rs'`

Для private методов меню проверять все упоминания имени, а не только непосредственный вызов. Конкретные имена, строки и результаты первичного поиска сохранены в JSON выше. Вхождение имени в `pub mod`, комментарии или тесте не считалось runtime-подключением.

## Исторические проверки и исправления

База сверки:
- исходники `yandere` (`src/`, `loader/`, `tools/`);
- полный дамп build `14201` (`patch 1.42.0.1`, `C:\Users\dmitr\Downloads\AyuGram Desktop\include`);
- локальные PE-файлы CS2 (`client.dll`, `scenesystem.dll`, `filesystem_stdio.dll`, `engine2.dll`, `inputsystem.dll`, `resourcesystem.dll`, `materialsystem2.dll`, `particles.dll`, `tier0.dll`);
- референс `xant1nne/wallbang-main` (`C:\Users\dmitr\Downloads\wallbang-main\wallbang-main`);
- реальный runtime-лог игры (`C:\Users\dmitr\OneDrive\Desktop\yandere_log.txt`, 4 234 строки).

> Документ фиксирует состояние кода и подтверждённые причины дефектов. Единственным роадмапом остаётся `docs/ROADMAP.md`.

---

## 1. Оффсеты, схемы и сигнатуры (build 14201)

### 1.1. Проверка схем (`schemas/schemas.json`)
- Проверены **59** schema-констант из `src/config/src/signatures/offsets.rs`: **59/59 совпадают** с дампом build `14201`.
- Уточнение владения классами:
  - `m_iMaxClip1 = 0x4D0` принадлежит `CBasePlayerWeaponVData` (в `offsets.rs` в комментарии указан `CCSWeaponBaseVData`).
  - В build `14201` поле столкновений у `C_BaseEntity` называется `m_pCollision = 0x340` и является **указателем** (`CCollisionProperty*`), а не встроенной структурой `m_Collision`. Это критично для будущего переноса `mins`/`maxs` в `pixelsurf.rs`.
- Подтверждённые смещения полей для `combat/weapon.rs` и `movement/pixelsurf.rs` в build `14201`:
  - `C_BasePlayerPawn::m_pMovementServices = 0x1330`
  - `CBasePlayerController::m_nTickBase = 0x6B8`
  - `C_BasePlayerWeapon::m_nNextPrimaryAttackTick = 0x1918`
  - `CCSWeaponBaseVData::m_nNumBullets = 0x730`
  - `CCSWeaponBaseVData::m_nDamage = 0x820`
  - `CCSWeaponBaseVData::m_flHeadshotMultiplier = 0x824`
  - `CCSWeaponBaseVData::m_flArmorRatio = 0x828`
  - `CCSWeaponBaseVData::m_flRange = 0x830`
  - `CCSWeaponBaseVData::m_flRangeModifier = 0x834`
  - `C_CSWeaponBase::m_flTurningInaccuracyDelta = 0x1A44`
  - `C_CSWeaponBase::m_flRecoilIndex = 0x1A68` (`end - begin + 4 = 0x28 <= 256`, диапазон корректен).
- `offsets/offsets.hpp` подтверждает глобалы: `EntityList = 0x27145B0`, `LocalPlayerController = 0x2536300`, `LocalPlayerPawn = 0x255EAB8`, `ViewMatrix = 0x25643D0`, `ViewAngles = 0x2574BE8`, `CSGOInput = 0x2574560`, `GlobalVars = 0x222AAD0`, `Prediction = 0x255E9C0`, `GlowManager = 0x255B110`, `pGameTraceManager = 0x2221B10`, `engine2::BuildNumber = 0x6B2D1C`, `engine2::NetworkGameClient = 0x9AFB70`, `inputsystem::InputSystem = 0x46BC0`.

### 1.2. Проверка сигнатур (`tools/audit_offsets.mjs` + `tools/audit_camera.mjs`)
- **Уникальны на локальных DLL (56 + 4 проверенных напрямую)**:
  - `scenesystem.dll`: `SIG_UPDATE_LIGHT_OBJECT` → `0x19F300` (в `audit_offsets.mjs` ошибочно помечалась как `missing`, т.к. скрипт по умолчанию ищет неизвестные имена в `client.dll`, а не в `scenesystem.dll`).
  - `client.dll`: `SIG_CALC_VIEWMODEL_VIEW` → `0xD0C890`, `SIG_TRACE_PLAYER_BBOX` → `0x8E0B20`, `SIG_INIT_PLAYER_MOVEMENT_TRACE_FILTER` → `0x8BDAC0`.
  - `client.dll` (camera slots): `OverrideView` slot `0x1C9F628` → `0xB97500`, `HandleViewAngles` slot `0x1C9D4F0` → `0xCE6C20`.
- **Неоднозначные сигнатуры (4 штуки, требуют сужения или удаления, если не используются)**:
  - `SIG_CREATE_MOVE_PROLOGUE`
  - `SIG_PANORAMA_RUN_SCRIPT`
  - `SIG_DRAW_SCENE_OBJECT_ARRAY`
  - `SIG_PREPARE_SCENE_MATERIAL`
- **Несогласованность модуля в `audit_offsets.mjs` vs код**: `audit_offsets.mjs:34` относит `SIG_PARTICLE_INIT_PATH` к `particles.dll`, тогда как `src/feature/src/world/weather.rs:173` сканирует его в `client.dll`.

---

## 2. Критичные дефекты по подсистемам (подтверждено кодом и логом)

### 2.1. `CreateMove` и отсутствие пересчёта CRC (P0 — ломает AA, Rage, Silent)
- **Файлы**: `src/app/src/lib.rs:93-106`, `src/core/src/systems/usercmd.rs`, `src/config/src/signatures/patterns.rs:71-90`.
- **Проблема**:
  1. `hk_create_move` вызывает `combat::cmd::on_create_move(cmd, state)` **после** `original(this, slot, active)` и **нигде в проекте не вызывает пересчёт CRC** для `CBaseUserCmdPB`. Сигнатуры `SIG_CMD_SERIALIZE` (`0x124C5F0`), `SIG_CMD_SET_MESSAGE_DATA` (`0x1234090`) и `SIG_CMD_STRING_COPY` (`0x1483F0`) только сканируются и пишутся в лог (`src/app/src/lib.rs:357-358`), но ни разу не вызываются.
  2. В `wallbang-main/project/core/systems/impl/input.cpp:20-91` в конце каждого тика `input::apply()` обязательно делает:
     - выравнивание subtick-движения (`analog_forward_delta`, `analog_left_delta`);
     - аллокацию/синхронизацию `pInButtonState` (`buttonstate1/2/3`, `BASE_BITS_BUTTON_PB`);
     - санитизацию `attack1_start_history_index` / `attack2_start_history_index`;
     - вызов `calculate_crc(base)`.
- **Последствие**: правки `CBaseUserCmdPB::pViewAngles`, `forwardmove`, `leftmove` и `buttons` после оригинального `CreateMove` уходят со старым CRC — из-за этого AA, Rage и movement-коррекция на сервере работают криво или игнорируются.

### 2.2. World Lighting и Rain Lightning (P0 — `light_calls=0`, `embedded_reads=0`)
- **Файлы**: `src/feature/src/world/scene.rs:42-115`, `src/feature/src/world/weather.rs:206-223, 588-644`, `src/feature/src/world/lightning.rs`.
- **Подтверждённые факты из лога (`yandere_log.txt:4103`)**:
  - `world diag: ... light_hooks=3 light_calls=0 light_hits=0` за **40 720 кадров**.
  - `weather3d: hook=true active=true effect=0x1000000 embedded_reads=0 | lightning: strikes=0 beams=0`.
- **Корневая причина (world lighting)**:
  - `scene.rs` хукает только 3 прямых `E8`-вызова `UpdateLightObject (0x19F300)`: `0x1A30A6`, `0x1A369C`, `0x1C0CC7`.
  - Анализ `scenesystem.dll` показал хвостовой переход `0x19F5B0 (E9 -> 0x19F300)`, адрес которого лежит в vtable по **`.rdata+0x5FE6C0`**. Движок вызывает `UpdateLightObject` через этот vtable-слот, полностью обходя 3 `E8`-сайта.
- **Корневая причина (weather & lightning)**:
  - `CreateParticleEffect` возвращает валидный handle `0x1000000` даже когда embedded `.vpcf` не загрузился (`embedded_reads=0`), из-за чего `weather::is_active()` ложно становится `true`.
  - В `hk_service_read` (`weather.rs:588`) отсутствует счётчик вызовов самого хука (`service_calls`), поэтому нельзя отличить «vtable-слот `filesystem_stdio.dll+0x1AECA0` не вызывался» от «вызывался, но не совпал layout `request - 212 / -208` или строка пути».
  - У `lightning.rs` обе половины были мертвы: вспышка шла через `scene::set_lightning_flash` в `hk_draw_light` (`light_calls=0`), а 3D-молния — через `particles/embedded/tracer.vpcf` (`embedded_reads=0`).

### 2.3. Ragebot и Weapon Backend (P0 — не стреляет / отсекает цели)
- **Файлы**: `src/feature/src/combat/mod.rs`, `src/feature/src/combat/weapon.rs`, `src/feature/src/combat/target.rs`, `src/feature/src/combat/cmd.rs`.
- **Найденные дефекты**:
  1. `combat/mod.rs:144`: `target::select` выбирает ровно **одного** врага (по расстоянию/FOV до `p.origin` — до ног, а не до головы). Если этот враг за стеной, второй открытый враг вообще не проверяется.
  2. `combat/mod.rs:160-180`: проверяется только **`points[0]`** (первый включённый хитбокс) и **первый** кандидат multipoint (`candidates.first()`). Остальные хитбоксы и multipoint-точки не перебираются.
  3. `combat/cmd.rs:108-112`: выстрел делает только `cmd.add_buttons(IN_ATTACK)` без subtick press/release и без пересчёта CRC.
  4. `combat/mod.rs`: полностью отсутствует компенсация отдачи (`m_aimPunchAngle` / `GetAimPunch`).
  5. `combat/mod.rs`: нет реального autowall по поверхностям (`combat/autowall.rs` — только чистая математика, не подключённая к live-трассировкам).
  6. `combat/weapon.rs:41-66`: `resolve_field()` работает без логирования сбоев и без обхода родительских классов схемы (хотя на build `14201` все текущие поля лежат прямо на запрашиваемых классах, любая ошибка `SchemaSystem_001` тихо обрывает весь `Weapon::read()` с `None`).
  7. `combat/weapon.rs:98-99`: жёстко отбрасываются дробовики (`bullets != 1`), револьвер (`64`), тазер (`31`).

### 2.4. Anti-Aim (P1 — слабая логика и неполная коррекция движения)
- **Файлы**: `src/feature/src/combat/antiaim.rs`, `src/core/src/systems/usercmd.rs:278-330`.
- **Найденные дефекты**:
  1. `usercmd.rs:320-328` корректирует только float `forward_move` / `side_move`, но **не синхронизирует биты кнопок** `IN_FORWARD | IN_BACK | IN_MOVELEFT | IN_MOVERIGHT` на земле (в `wallbang-main/combat/impl/misc.cpp:168-189` кнопки на земле обязательно переписываются по знакам `forwardmove`/`leftmove`).
  2. Нет пересчёта CRC после `set_base_view_angles` (см. п. 2.1).
  3. `antiaim.rs:56` выключает AA при `IN_RELOAD` и при `IN_ATTACK2` для любого оружия (в `wallbang-main` `IN_ATTACK2` отключает AA только для ножа, гранат и R8).
  4. `antiaim.rs:47` удерживает `RwLockReadGuard` на `settings` на всё время работы функции (включая чтение `Pawn::local()`, `real_view()`, `snapshot()` и запись в `UserCmd`).
  5. `antiaim.rs:66` + `camera.rs:57-69`: `handle_angles` сохраняет/восстанавливает углы прямой записью по адресу из `GetViewAngles` вместо `SetViewAngles` (как в `wallbang-main/cheat.cpp:369`), и только при `antiaim || ragebot`.

### 2.5. Камера, 3-е лицо, Viewmodel и Aspect Ratio (P1)
- **Файлы**: `src/feature/src/misc/camera.rs`, `src/config/src/signatures/offsets.rs:21-35`.
- **Найденные дефекты**:
  1. **3-е лицо**: в `camera.rs` сейчас пишется `CSGO_INPUT_IN_THIRDPERSON = 1` (`0x229`) + `VIEW_SETUP_ORIGIN` (`0x4A0`), но не пишется `VIEW_SETUP_VIEW_ANGLE` (`0x4B8`) и не проверяется, что `hit.hit_entity == world` (entity index 0, как в `wallbang-main/camera.cpp:82-86` — иначе камера может схлопываться на самого игрока или триггеры). Также при включённом `CSGO_INPUT_IN_THIRDPERSON = 1` штатный `CAM_Think` движка на следующем кадре вмешивается в `CViewSetup`, если не синхронизировать углы/состояние.
  2. **Viewmodel**: сейчас меняется через `cvar::apply` каждые `250 мс` (`CVAR_REFRESH`), что даёт рывки и ограничения cvar-диапазонов. В `wallbang-main/cheat.cpp:387-398` это делается нативно через хук `CalcViewmodelView` (`0xD0C890`, запись `thisptr + 0x80/0x84/0x88/0x90`). Сигнатура `SIG_CALC_VIEWMODEL_VIEW` уже добавлена в `patterns.rs`, но в `core/utilities/hooks.rs` нет prologue/inline-хука (только `VTableHook` и `CallHook`).
  3. **Aspect ratio**: перенесён 1:1 из `wallbang-main/camera.cpp` (работает вне живого pawn, при выключении сбрасывает `VIEW_FLAG_EXPLICIT_ASPECT`), требует проверки в живом клиенте.

### 2.6. Movement и Pixelsurf (P1)
- **Файлы**: `src/feature/src/movement/impls.rs`, `src/feature/src/movement/pixelsurf.rs`, `src/core/src/systems/trace.rs`.
- **Что уже исправлено в этой сессии**:
  - Убран `WriteProcessMemory` из `memory::write()` → `cm_max` при прыжке упал с **30 мс** до **0.24 мс** (`yandere_log.txt:3951`), FPS держится `172–188` при `changed=407`.
  - Закрыт краш `client.dll+0x4F6E15` (`CBaseUserCmdPB::Clear` на `NULL` `pInButtonState`) в `usercmd.rs:412-417`.
  - Переведён `Pawn::move_type()` на `m_nActualMoveType (0x526)` + добавлен `MOVETYPE_OBSERVER (8)`.
  - Перенесён C++ pixelsurf в `pixelsurf.rs` + `Pixel surf silent` в меню.
- **Что остаётся проблемой**:
  1. `pixelsurf.rs` пока трассирует стены через `trace::trace_checked` (лучи), а не через `TracePlayerBBox (0x8E0B20)` + `InitPlayerMovementTraceFilter (0x8BDAC0)` — для точного pixelsurf на углах/рёбрах нужен реальный bbox-trace и подтверждённый `start_solid` в `GameTrace`.
  2. В `pixelsurf.rs` при подключении `mins`/`maxs` нужно **разыменовывать** указатель `pawn + PAWN_COLLISION (0x340)`, а не прибавлять `0x340` как встроенную структуру.
  3. В `movement/impls.rs:35` остаётся warning неиспользуемого импорта `memory`; в `pixelsurf.rs` пока нет вывода уведомления `pixelsurfed` в чат/HUD.

---

## 3. Производительность и архитектура (Core, Render, Skins, Loader)

### 3.1. `Present` hook и `GameState::refresh()` (P1 — скрытый жор FPS в 5v5)
- **Файлы**: `src/core/src/systems/state.rs:285-408`, `src/core/src/utilities/memory.rs`.
- **Данные из лога (`yandere_log.txt:3121-4105`)**:
  - При **1 игроке** (`entries=207, players=1`): `hook = 880–1060 us`, из них `refresh = 690–795 us` (`iterate = 250 us`, **`pawns = 430–515 us`**).
  - Причина: `memory::read_unchecked()` всё ещё вызывает Win32 syscall **`ReadProcessMemory(GetCurrentProcess(), ...)`** для каждого поля каждого из ~207 entity в цикле `Present`! На полном сервере 5v5 (500–800 entity, 10 игроков) это вырастет до **3–6 мс на кадр прямо в render-потоке**.
  - При этом `memory::write()` уже переведён на прямой доступ, а `ReadProcessMemory` в `memory.rs` оставлен (плюс осталось объявление неиспользуемой `WriteProcessMemory` → compiler warning).

### 3.2. `hooks.rs` — отсутствие branch-safe Inline/Prologue хука
- **Файл**: `src/core/src/utilities/hooks.rs`.
- **Состояние**: реализованы только `VTableHook` и `CallHook`. Это хорошо для безопасности, но блокирует перенос функций без уникальных vtable/call-сайтов (например, `CalcViewmodelView` — 16 байт чистого пролога без RIP-инструкций, `HandleBulletPen`, `ParseReportHit` для bullet impacts/tracers).

### 3.3. Shutdown и жизненный цикл потоков (`src/app/src/lib.rs:823-888`)
- `yd_shutdown` грамотно ждёт завершения `skins` и `clantag` на игровом потоке, отключает `Lua` на owner-потоке и удерживает модуль в памяти (без небезопасного `FreeLibrary`), что соответствует правилам безопасности.
- **Риск**: при `skin profile` (строка 3189: `max=11553us`) первая пересборка материала в `FSN` даёт разовый пик `11.5 мс`, далее `mean=56us` (на 1 оружие) — приемлемо, но стоит помнить при добавлении полного инвентаря.

### 3.4. Loader (`loader/src/manualmap.rs`)
- Manual map проверяет static TLS и delay imports до инъекции, регистрирует unwind-таблицы, использует `Local\yandere.manualmap.*` mutex и 120s ожидание `YANDERE_INIT_STATUS == READY`. Архитектурных багов при аудите не выявлено.

### 3.5. Текущие предупреждения компилятора (tech debt)
- `src/core/src/utilities/memory.rs:15`: неиспользуемый `extern fn WriteProcessMemory`.
- `src/feature/src/movement/impls.rs:35`: неиспользуемый импорт `memory`.
- `src/render/src/menu/core.rs:371-373, 5037`: неиспользуемые поля `inspect_model_fx`, `inspect_overlay_fx`, `inspect_stattrak_col` и переменная `rc`.
- `src/render/src/widgets/ui.rs:1373`: неиспользуемая переменная `border`.
- `vendor/parking_lot_core-0.9.12`: deprecated `std::u32::MAX`.

---

## 4. Приоритетный план исправлений

### P0 — Чинит сразу несколько сломанных фич
1. **Пересчёт CRC + `input::apply()` в `usercmd.rs` / `app/src/lib.rs`**: подключить `SIG_CMD_SERIALIZE` + `SIG_CMD_SET_MESSAGE_DATA` + `SIG_CMD_STRING_COPY`, синхронизировать `pInButtonState` и выравнивание subtick-движения по схеме `wallbang-main/input.cpp`.
2. **World Lighting vtable hook в `world/scene.rs`**: подключить `VTableHook::install_slot(scenesystem + 0x5FE6C0, hk_draw_light)` (с проверкой цели `0x19F5B0` → `0x19F300`), чтобы наконец появились `light_calls > 0` и заработали и world lighting, и вспышка молний.
3. **Диагностика и фикс `hk_service_read` в `world/weather.rs`**: добавить счётчик `service_calls`, проверить реальный layout `request` в `filesystem_stdio.dll` build `14201`, чтобы `embedded_reads > 0` оживил 3D-дождь/снег/звёзды и 3D-молнии (`tracer.vpcf`).

### P1 — Довести до рабочего состояния в игре
4. **Ragebot (`combat/mod.rs`, `combat/cmd.rs`, `combat/weapon.rs`)**: перебирать всех врагов и все включённые хитбоксы/multipoint (не только `enemies[0]` и `points[0]`), добавить aim-punch/recoil compensation, subtick `IN_ATTACK` и диагностику сбоев `Weapon::read()`.
5. **Anti-Aim (`combat/antiaim.rs`, `usercmd.rs`)**: добавить запись кнопок `IN_FORWARD/BACK/MOVELEFT/MOVERIGHT` на земле при movement fix, сузить блокировку `IN_ATTACK2`, отпускать `settings` lock до тяжёлых чтений, перевести `handle_angles` на `SetViewAngles`.
6. **3-е лицо и Viewmodel (`misc/camera.rs`, `core/utilities/hooks.rs`)**: добавить фильтр `hit_entity == world` и запись `VIEW_SETUP_VIEW_ANGLE` для стабильного 3-го лица; добавить пролог-хук или call-site хук для нативного `CalcViewmodelView (0xD0C890)` вместо 250ms cvar-polling.
7. **Pixelsurf native bbox (`core/systems/trace.rs`, `movement/pixelsurf.rs`)**: подтвердить ABI `TracePlayerBBox (0x8E0B20)`, `InitPlayerMovementTraceFilter (0x8BDAC0)` и смещение `start_solid`, подключить чтение `mins`/`maxs` через указатель `m_pCollision (0x340)`.

### P2 — Новые функции по роадмапу и оптимизация FPS
8. **Визуальные эффекты (по `wallbang-main/misc/impl/impacts.cpp`)**: bullet tracers, bullet impacts, hitmarker/hitsound и kill effects.
9. **Оптимизация `GameState::refresh()` (`state.rs`)**: фильтровать не-игроков до тяжёлых чтений и убрать лишние `ReadProcessMemory` syscalls из горячего цикла `Present` (снизить `refresh` с ~`785 us` до <`150 us`).
10. **Автоволл и backtrack**: подключить live penetration к `combat/autowall.rs`, реализовать server-валидный backtrack.

### P3 — Чистота кода и инструментов
11. Добавить `SIG_UPDATE_LIGHT_OBJECT: 'scenesystem.dll'` и исправить модуль `SIG_PARTICLE_INIT_PATH` в `tools/audit_offsets.mjs`; почистить 4 неоднозначные сигнатуры в `patterns.rs` и убрать 6 compiler warnings.


## Повторный аудит функций — 03.12.2026

Проверка текущих исходников, без компиляции и игрового запуска. Это перечень подтверждённых дефектов проверенных путей, не подтверждение работоспособности всех функций.

### P1: устаревшее состояние movement HUD

`src/feature/src/movement/impls.rs:350-397`: ранние выходы при недоступных settings, открытом меню, потере фокуса, блокировке mutation/build и неудачном acquire не сбрасывают опубликованный MOVEMENT_ACTIVITY. Ветка menu/focus сбрасывает MovementState, но не atomic HUD. Поэтому хоткеи и индикаторы могут продолжать показывать active. Shutdown также не обнуляет опубликованную активность. Нужен единый сброс публикации при прекращении обработки.

### P1: старый snapshot остаётся валидным после потери источника

`src/core/src/systems/state.rs:238-259`: build guard, unresolved offsets и отсутствие client.dll завершают refresh без инвалидации предыдущего snapshot. Потребители могут получить старые players, local_address и valid=true. Нужно публиковать невалидное состояние на этих путях; отдельно проверить disconnect/reconnect.

### P2: список наблюдателей зависит от выбранной вкладки

`src/render/src/menu/core.rs:3203`: условие spectator_list && self.tab != 2 скрывает HUD на вкладке 2 даже при закрытом меню: последняя выбранная вкладка сохраняется. Удалить зависимость runtime HUD от вкладки либо ограничить её открытым preview.

### P2: настройка акцента игнорируется

`src/render/src/widgets/ui.rs:46-68`: Style::new принимает _accent, но подставляет фиксированные accent и checkbox_mark. Выбор цвета в настройках не влияет на эти элементы. Согласовать использование переданного цвета с выбранным визуальным референсом.

### P2: Snapshot.client_tick никогда не заполняется

`src/core/src/systems/state.rs:150,260-420`: поле определяется, snapshot создаётся через Default, присваивания client_tick нет. Сейчас прямых потребителей поля в src не найдено; это дефект данных API, а не доказанная причина игрового сбоя. Не использовать поле для кеширования до подключения источника тика.

### Ограничения функций

Stickers явно обозначены как not implemented в menu/core.rs. Recorder проверяет формат и размер файлов, но pause/seek, tick gaps и map transitions требуют отдельного runtime-теста. ReadProcessMemory остаётся в memory.rs: наличие системных вызовов подтверждено, актуальная стоимость в FPS не измерялась. Отсутствие TODO не означает готовность функции.


## Исправления после повторного аудита (03.12.2026)

Внесено в исходники:
- Movement публикует неактивное состояние при ранних выходах и shutdown.
- При недоступном build/offsets/client refresh сбрасывает snapshot и кеш имён.
- Список наблюдателей больше не зависит от выбранной вкладки.
- Style использует переданный accent для панели и checkbox.
- Recorder playback/capture используют фактическое открытие меню вместо устаревшего settings.menu.open.
- atomic_write удаляет временный файл при ошибке только если успешно создал его сам; конфликт create_new больше не приводит к удалению существующего файла.
- Multicombo ограничен восемью видимыми строками, поддерживает колесо и открытие вверх у нижней границы экрана.

Добавлены regression checks: очистка snapshot/имён, применение акцента, сохранение координат HUD при roundtrip профиля. Тесты не запускались: AGENTS.md запрещает компиляцию без отдельного явного запроса. rustfmt --check для шести изменённых Rust-файлов прошёл.

Остаётся открытым:
- Snapshot.client_tick не имеет подключённого источника; значение не объявляется валидным.
- Weather/lightning, native command CRC, точность combat, ABI trace, crash/shutdown, GPU resize требуют дальнейшего анализа и runtime-проверки. Этот проход не закрывает их.
- Lua: просмотрены EventBus subscribe/unsubscribe, runtime budget, dispatch и shutdown; новых подтверждённых дефектов в этих просмотренных путях не зафиксировано. Это не полный security audit всех bindings.
- Recorder: проверены файловые лимиты, validate, capture/playback, pause/seek/step. Исправлена проверка меню; синхронизация тиков и поведение маршрута требуют игрового теста.
- Профили: просмотрены bounded read, validate_name, atomic replace; исправлена очистка временного файла. Изменения файловой системы под конкурентной внешней модификацией не тестировались.

Полный runtime-аудит не завершён. Старые пункты и прежние результаты сборки не являются проверкой этих новых изменений.


## Заключительный офлайн-проход (03.12.2026)

### Выполненные проверки

- node tools/audit_offsets.mjs: exit 0; 57 unique, 0 missing, 4 ambiguous. Исправлена карта модулей SIG_PARTICLE_INIT_PATH (client.dll) и SIG_UPDATE_LIGHT_OBJECT (scenesystem.dll). DW_VIEW_MATRIX, DW_CSGO_INPUT, DW_INPUT_SYSTEM совпали. build=null: build 14201 этим прогоном не подтверждён. 125 offset entries остаются unverified по модели скрипта. Отчёт target/offset-audit.json.
- node tools/audit_camera.mjs: exit 0. OverrideView slot 0x1C9F628 -> 0xB97500; HandleViewAngles slot 0x1C9D4F0 -> 0xCE6C20. Подтверждены найденные адреса bbox/filter, viewmodel и filesystem slot на локальных PE. Нахождение функции не доказывает её ABI.
- node --check tools/audit_offsets.mjs: exit 0.
- rustfmt --check: exit 0 для state, ui, menu/core, movement/impls, recorder, storage, weather. Это синтаксический/форматный разбор, не проверка типов.

### Дополнительные исправления

- hk_service_read копирует имя через memory::read_bytes; при недоступной памяти вызывает оригинал. Прямые copy_nonoverlapping из request/text_ptr для имени удалены. Добавлен service_calls.
- destroy_active не передаёт effect handle другому particle manager: manager должен совпадать с last_manager.
- Snapshot не читает weapon services/ammo при отсутствии соответствующего ESP-потребителя. Отключённые flags не запускают чтение money/helmet/C4.

### Итог по подсистемам

| Подсистема | Проверено в этом и предыдущем проходах | Статус |
|---|---|---|
| Меню/HUD | hit regions, popup/list/color clipping, tabs, drag, accent, spectators | Исправления внесены; живой ввод не проверен |
| Snapshot/FPS | guards, invalidation, optional reads, name cache | Исправления внесены; замер frame time отсутствует |
| Профили | bounded reads, имена, atomic replace, HUD roundtrip test | Исправлена очистка temp; тесты не запускались |
| Recorder | validate, map/ticks, pause/seek/step, menu gate | Исправлен menu gate; replay в игре не проверен |
| Lua | event subscriptions, callback dispatch, limits, shutdown | Новых доказанных дефектов просмотренных путей нет; bindings проверены не полностью |
| Weather/lightning | manager lifetime, resource hook, timers/expiry, диагностика | Исправлены два дефекта; visible particles/lighting не подтверждены |
| Камера | verified slots, restore paths, collision trace use | Адреса проверены офлайн; native ABI/runtime остаются открыты |
| Commands/combat | CreateMove ordering, dispatch, CRC presence, direct-hit path | CRC отсутствует; выбор одной цели/точки и direct-only penetration остаются ограничениями |
| Trace | resolve cache, structs, checked fallback | Native bbox ABI/start_solid не подтверждены; cache может сохранить failed resolution |
| Loader | PE bounds/export parsing, mapping preconditions, READY guard | Повторный просмотр; отдельный host smoke test не выполнялся |
| Shutdown/render | restore ordering, retained module, Present stop gate, resource drop | Нет доказательства отсутствия in-flight callback races; stress test нужен |
| Resources | просмотр VTEX/VPK entry points и существующих лимитов | Не выполнен полный fuzzing/аудит всех декодеров |

### Открытые дефекты, не замаскированные отметкой done

1. Пересчёт command CRC отсутствует после изменения команды. Требуется проверка native serialize/set-message/string-copy ABI и владения буфером. Нельзя считать AA/silent/movement подтверждённо исправными.
2. World lighting использует только три E8 call sites; ранее выявленный vtable/tail путь по-прежнему не перехвачен. Нулевые light_calls из прежнего лога этим проходом не опровергнуты.
3. Валидный particle handle не подтверждает загрузку VPCF или видимый эффект. Добавленный service_calls позволяет уточнить причину; runtime read completion не подтверждён.
4. Четыре неоднозначные сигнатуры остаются: CREATE_MOVE_PROLOGUE, PANORAMA_RUN_SCRIPT, DRAW_SCENE_OBJECT_ARRAY, PREPARE_SCENE_MATERIAL. Скрипт сообщает неоднозначность, адреса не подставлены наугад.
5. Snapshot.client_tick не заполнен. Trace OnceLock может навсегда сохранить ошибку первого resolve. Native bbox/start_solid и точность prediction не подтверждены.
6. Полный аудит всех Lua bindings, всех resource decoders и конкурентных callback shutdown путей не завершён. Просмотр названий/поиск TODO не заменяет такую проверку.

Завершены перечисленные офлайн-проверки и исправления. Полный проект с runtime, всеми функциями и устранением всех найденных дефектов завершённым НЕ объявляется. Для оставшихся native вопросов нужны доказательства ABI/вызовов, а для сборки и выполнения regression tests — отдельное разрешение по AGENTS.md. Игра и loader не запускались.


## Проверка сборки и тестов после разрешения полного прогона

Последняя актуальная проверка 03.12.2026 заменяет прежние пометки «тесты не запускались» для перечисленных regression tests:

- cargo test --locked --workspace --all-targets: exit 0, 126 passed, 0 failed, 2 ignored. Лог target/full-audit-tests.log. Прогон выполнен повторно после последней правки trace.
- cargo test --locked -p yandere_resources --lib -- --ignored: exit 0, 2 passed, 0 failed. Лог target/full-audit-vpk-tests.log. Оба пропущенных VPK-теста проверены отдельно на локальных игровых ресурсах.
- Успешно собраны test targets всех workspace crates и examples. Пройдены новые проверки очистки snapshot/имён, акцента, floating hit region и roundtrip координат HUD, существующие тесты Lua, recorder, загрузчика, render и ресурсов.
- Дополнительно исправлен trace resolver: ранний вызов до появления client.dll/размера модуля возвращает временную недоступность и больше не фиксирует её навсегда в OnceLock. Неоднозначный/неполный набор сигнатур загруженного модуля и native ABI этим не подтверждены.
- CPU preview меню создан тестом и просмотрен: src/render/target/tmp/menu_preview.png. Это не проверка интерактивного Windows/DX11 ввода.

Остаются предупреждения deprecated std::u32::MAX в vendor, неиспользуемые declarations/поля UI/import и linker LNK4098 в Lua test target. Тесты их не превращают в compile errors, но предупреждение о смешанном CRT отдельно требует внимания при изменении сборочной конфигурации.

Итоговая граница: 128 тестов прошли в двух наборах. Компиляция и локальные тесты подтверждены. Работа в CS2, frame time, native CRC/lighting/resource completion, полноценный аудит всех bindings/декодеров и race-free shutdown не подтверждены. Все эти пункты остаются открытыми, а не скрываются успешным exit code.


## Исправления по присланному include build 14201

Этот раздел заменяет прежние выводы об отсутствии CRC и неподключённом lighting slot в текущих исходниках.

### Command layout и CRC

Источник: C:/Users/dmitr/Downloads/AyuGram Desktop/include/engine/cbaseusercmdpb.h, cinbuttonstatepb.h, cmsgqangle.h, cusercmd.h; status.json: build_number=14201. Исправлены forward/side/up: 0x58/0x5C/0x60, tick: 0x54, seed: 0x6C, mouse: 0x70/0x74. Старые значения были на 8 байт ниже и могли затрагивать execution_notes/legacy command/tick. Regression test теперь использует независимые literal offsets и проверяет сохранность соседних полей.

Добавлен usercmd_crc.rs: canonical fixed64 button masks + float view angles; синхронизация трёх button words; поле move_crc +0x30, has-bit 1. Финализация вызывается после command dispatcher. При отсутствии готового CRC backend правки команды пропускаются; сбой финализации блокирует command features до перезапуска.

ABI SerializeMoveCrc подтверждён локальным dumpbin /DISASM: client.dll RVA 0x1234090 читает ArenaStringPtr* в RCX, source string в RDX и arena в R8. Source length +0x10/capacity +0x18; heap pointer читается при capacity>=16; содержимое копируется через 0x14E1D0. Вместо выделяемого string_copy temporary используется заимствованный 32-byte MSVC string с указателем на bounded stack payload (максимум 46 байт). Native helper его копирует; временное игровое heap-выделение не требуется.

Добавлен tools/audit_command_layout.mjs: 13/13 полей совпадают с присланными SDK headers; target/command-layout-audit.json. Проверка заголовков не равна runtime ABI smoke test.

### World lighting

Локальный scenesystem.dll PE подтверждает: vtable slot RVA 0x5FE6C0 -> thunk 0x19F5B0, opcode E9 -> UpdateLightObject 0x19F300. Добавлен VTableHook на проверяемый slot вместе с прежними direct-call hooks. Original вызывает непосредственно target, поэтому обходится перехваченный slot. Shutdown восстанавливает slot; диагностика учитывает этот hook. Фактические light_calls/light_hits после изменения не получены.

### Weather resources

- failed API resolution больше не кешируется навсегда; отсутствие раннего ResourceSystem остаётся retryable;
- installed() проверяет наличие SERVICE_HOOK, а не только ненулевой original;
- request name нормализуется по разделителям и ASCII case; известные embedded resource names сравниваются точно, backup/похожие имена отклоняются;
- delivery bit и embedded_reads публикуются после успешной выдачи буфера/fs_close;
- ACTIVE_3D требует handle и delivery bit соответствующего ресурса; handle без выдачи ресурса остаётся pending, затем ограниченно повторяется через INSTALL_RETRY;
- счётчик delivery означает выдачу байтов filesystem hook, а не доказательство видимого GPU-эффекта.

### Проверки

- Первый параллельный workspace test: failure существующего hook batch test с ThreadsBusy. Не замаскирован: target/dump-fixes-tests.log.
- Повторный cargo test --locked --workspace --all-targets -- --test-threads=1: exit 0; 128 passed, 0 failed, 2 ignored (VPK). target/dump-fixes-tests-serial.log.
- После последней правки API retry/installed: cargo test --locked -p yandere_feature --lib -- --test-threads=1: exit 0; 48 passed, 0 failed. target/dump-weather-final-tests.log.
- Финальный cargo check --locked --workspace --all-targets: результат target/dump-fixes-check.log.
- Игра не запускалась. Runtime CRC acceptance, lighting render, resource completion/particles и FPS требуют отдельной игровой проверки; не объявлены подтверждёнными.


## Индивидуальный combat/rage аудит

Подробный повторный разбор всех 15 combat-файлов и активных Rage/Legit-панелей: [AUDIT-COMBAT.md](AUDIT-COMBAT.md). Подтверждены C01–C14; native ABI/runtime вопросы отделены от доказанных дефектов. Combat tests: 13 passed, 0 failed; target/combat-audit-tests.log. Боевой код этим проходом не изменялся.

### 03.12.2026 — повторные клики, dead regions, bhop preflight

Свежая сессия лога 1796318030+: при включённом bhop изменённых команд 0, `move_avg=0`, `CRC backend unavailable` и многочисленные skips. При этом FPS падает до 9; измеренный render hook <1 мс. Это НЕ доказывает, что зависание находится внутри run_bhop: он в этих callbacks не исполнялся. Время original CreateMove ранее вообще исключалось из cm_total. Добавлены original_total/original_max, чтобы следующий лог различал native stall и наш callback.

Меню: устранено смешение Windows-message click и GetAsyncKeyState edge (одно нажатие могло дважды переключить галочку в разных кадрах). Очередь Windows и polling объединяются одним latch до отпускания; polling сохраняется для raw-input окон без legacy mouse messages. Регистрация gear-owner очищается при закрытии/смене страницы, чтобы идентичная подпись чужого checkbox не оставляла мёртвую gear-зону. Bind-chip теперь подписан Bind, резервирует ровно свою фактическую область. Child scrollbar получил клик/drag hitbox; wheel больше не прокручивает фон под popup. Тесты воспроизводят delayed click, stale gear owner и scrollbar click.

Команды: для существующего base PB недостающие optional buttons/view messages создаются штатными arena factories. Factories 4F8C80 / 674510 подтверждены нативными mutable-message call sites и дизассемблированием, кодовые префиксы проверяются перед использованием. Существующие messages/headers не заменяются. При одном bhop и отсутствии jump input CRC/messages не подготавливаются. При открытом меню/потере фокуса этот путь также не выполняется. Тест проверяет arena, live buttons/view, parent presence bits и отсутствие повторных allocations.

Стрейф: текущая реализация НЕ является полным predicted subtick airstrafer. Это аналоговый planner на команду плюс два subtick yaw-frame события в quantized режиме при наличии cvar/слотов, иначе восемь направлений. Добавлены отдельные runtime counters strafe_analog/yaw_frames/fallbacks; нельзя объявлять полноценную 32-step prediction реализованной. Изменения этого захода не добавляют новый planner.

Зависание на 10+ секунд и игровой FPS после этих изменений ещё не подтверждены исправленными. Runtime не запускался; результаты unit/workspace checks и release заносятся отдельно после завершения.

Проверка: workspace/all-targets — 149 passed, 0 failed, 2 ignored (target/menu-bhop-workspace-tests.log). После финального уточнения click latch — отдельный widgets::ui::interaction_tests прогон (target/menu-click-final-tests.log). Bhop hang и игровая отзывчивость остаются runtime checks; игра не запускалась.


Финальная проверка CRC: fingerprint снимается ДО создания optional messages; отсутствие любого из buttons/view означает обязательную финализацию CRC после подготовки, даже если feature dispatcher ничего больше не поменял. Регрессионный тест missing_optional обновлён и прошёл (target/bhop-crc-final-test.log).


Финальная release-сборка успешна (target/menu-bhop-build.log); оба Desktop EXE заменены, SHA256 совпадает: 8008F8B24023100E8E0410389296A7DC733530FB81967D8808DA9CC238467DCC. Дополнительный final click-latch прогон: 6 passed. Runtime зависание и полный subtick planner остаются открыты.


### Surface crosshair по присланному примеру

Добавлен read-only визуальный маркер в misc/surface_crosshair.rs: closest-hit shot trace от eye по реальному mouse view; точка вычисляется из ray fraction. На поверхности строится выпуклый квадрат 10×10 units по умолчанию, базис вычисляется по реальной нормали, поэтому поддерживаются X/Y/Z и наклонные стены. Четыре точки проецируются текущей view matrix; behind-camera/invalid normal/no-hit/all-solid не рисуются. Fill, outline, half-size и glow подключены к существующим PenetrationCrosshairSettings; новый half_size имеет serde/default=5.

Активное меню: Visuals → esp → Penetration surface marker, default off, настройки в popup. Работает независимо от master ESP. Geometry-only status явно указан в popup: цвет является оформлением маркера, НЕ результатом оценки пробиваемости. Native material/penetration calculation по-прежнему не реализован; blocked_* поля сохранены для совместимости профилей, но этот маркер их не использует.

Native trace выполняется только в client FrameStageNotify stage 6 с интервалом не чаще 16 мс. Present использует небольшой кэш, заново проецирует геометрию и не вызывает trace/weapon engine functions. Кэш отбрасывается при invalid/dead pawn и старении >150 мс. Direct-shot bindings теперь разрешаются при initialization worker, а не сканируют DLL при первом интерактивном trace. Движение, углы и кнопки не изменяются.

Регрессионные проверки: размер и winding квадрата, нахождение всех точек в плоскости нормали, три оси и наклон, perspective size falloff, behind-camera rejection. Игровая отрисовка этой сборки ещё не проверена.

Проверки surface marker: workspace/all-targets — 151 passed, 0 failed, 2 ignored (target/surface-crosshair-tests.log). После stack-only projection helper прошли 2 geometry/projection tests (target/surface-crosshair-geometry-tests.log). Новые поля профиля имеют serde/default; нативный query ABI не изменялся.


Surface marker release собран (target/surface-crosshair-build.log). Оба Desktop EXE обновлены, SHA256: 3F0C99130CE2F952EC960DF3194F38789550090AEBB08A10B77E8A4A77D6AEE3. Игровое изображение новой сборки ещё не подтверждено.


### Повторный проход четырёх задач

Исправлен дополнительный путь задержки: пять world-trace сигнатур раньше лениво сканировались первым callback; binding перенесён в initialization worker, interactive functions() только читает готовый OnceLock. AA view isolation больше не пропускается из-за занятости settings-lock: snapshot policy публикуется атомарно, а AA/Silent запрашивают защиту перед записью углов. Core23/feature60 tests passed: target/four-points-tests.log. Runtime ещё не проверен.

На момент промежуточного прохода planner и verdict ещё не были подключены. Этот статус заменён результатами следующего раздела.

### Завершение исходных правок четырёх пунктов — 03.12.2026

1. Bhop/FPS: world trace prebinding вынесен на initialization worker. Prediction-bhop больше не обходит autostrafe ранним return и не заменяет наземный jump прогнозом приземления. Повторная обработка команды больше не накапливает старые movement/yaw события. Измерения original CreateMove, собственного callback и CRC сохранены; прирост FPS и устранение 10-секундной остановки без нового игрового лога не заявляются.

2. AA/Rage: сохранены исправления shot-history index/presence, attack button words и readiness по command tick. Direct closest-hit trace использует проверенный ABI. Изоляция видимого mouse view требует обоих camera hooks; atomic policy устраняет зависимость от try_settings в view-sync hook. Это не подтверждает серверное принятие выстрела или отсутствие рывков без игры.

3. Subtick: восемь timed шагов, analog deltas от movement-service last impulses при quantize 0; yaw-frame шаги с возвратом суммарного yaw к нулю при quantize 1 и включённом sv_subtick_movement_view_angles. Публикация после AA. Shot commands пропускаются, jump/action/pitch события сохраняются; movement/yaw события заменяются при повторной публикации. Неактивные arena objects остаются в repeated storage для reuse, active count ограничен 32. При недоступности данных/аллокатора применяется прежний ограниченный fallback. Горизонтальный forecast использует air acceleration; native prediction/rollback и collisions внутри восьми шагов не реализованы.

4. Surface marker: native wrapper RVA 0x8859B0 подключён с live damage/penetration/range modifier/range оружия. ABI сверён по установленному client.dll build 14201, offline IDA report: target/native-penetration-audit/penetration.txt. Зелёный — выход из первой поверхности с положительным damage, красный — остановка, серый — неизвестно. Это не multi-wall autowall до выбранной цели и не подключение autowall к Rage. Visuals → esp → Penetration surface marker, default off. Старое описание geometry-only выше относится к предыдущей сборке.

TraceData хранится в одном стабильном heap buffer с try_lock без ожидания; проверяются inline pointers/capacity до и после native evaluation. При неожиданном native reallocation buffer удерживается и backend прекращает запросы, ограничивая повторные утечки; неизвестный destructor не вызывается. Такой fallback отображается серым и остаётся отдельным ограничением.

Проверки: полный cargo test --locked --workspace --all-targets -- --test-threads=1 — **155 passed, 0 failed, 2 ignored**, target/completion-final-tests.log. Проверены повторная публикация без накопления, сохранение jump/command angles, возврат yaw и сумма analog deltas для обеих веток, classifier exit/blocked/unknown, геометрия/projection marker. После замены thread-local на общий буфер повторно пройдены core/feature tests (target/completion-storage-tests.log); static TLS не используется. Native engine allocation/material result и server movement требуют игрового теста пользователем. Игра не запускалась.



Финальная release-сборка прошла loader PE/TLS validation (target/completion-build.log). Dist и обе Desktop-копии заменены, SHA256 совпадает: 65A58FB5618751F3FFAD23A1D65637C8F4AE958620C05230EC95A9C588768725. Приложенная сторонняя DLL не исследовалась по последнему указанию пользователя. Игра не запускалась.

### Legit trigger, seed trigger, RCS и humanize — 03.12.2026



Подключён отдельный command-thread backend combat/legit.rs и активная панель Legitbot. Triggerbot, seed trigger и standalone RCS включают command gate независимо от aimbot; все переключатели по умолчанию выключены. Rage имеет приоритет и сбрасывает Legit runtime. Смена pawn/оружия/выбранной группы, invalid snapshot, menu/focus и пауза >100 ms сбрасывают состояние; повторный callback одной команды не отправляет вторую mouse correction.

Triggerbot: прямой closest-hit ray по текущему view с aim punch, только живой enemy; delay 0–1000 ms отсчитывается через Instant без Sleep и требует непрерывного удержания цели. Потеря/смена цели сбрасывает delay. Учитываются weapon readiness/reload/ammo и настраиваемый collision-bounds hitchance. HC остаётся AABB estimate, не selected-hitbox parity. Hitboxes в панели относятся к aimbot; trigger проверяет прямое попадание в противника, без отдельного hitgroup selector. При неизвестном recoil/weapon/trace выстрела нет. Задержка исполняется с гранулярностью CreateMove.

Seed trigger: после того же acquisition delay вычисляет native seed для исходных view/tick, native spread и отдельный closest-hit ray. Выстрел допускается только при попадании в того же enemy. Не меняет seed, tick или spread angles, не использует nospread fixed-point search. Неудачный seed не перезапускает уже выдержанный delay. Серверная parity пока не подтверждена.

RCS: native C_CSPlayerPawn_GetAimPunch от services (schema m_pAimPunchServices), RVA 0x853020 build 14201; двухаргументный ABI сверён по локальной дизассемблированной функции (target/legit-aim-punch-abi.txt), prologue проверяется перед вызовом. Масштаб отдачи повторно не удваивается. Aim RCS вычитает punch из целевого угла; standalone компенсирует только изменение punch с заданного номера выстрела/strength и не возвращает мышь при сбросе shots. Коррекция идёт synthetic mouse delta; Legit aim больше не перенаправляет shot-history к удалённой точке.

Humanize: ограничивает изменение angular step при захвате цели, не перескакивает через цель; strength=0 сохраняет обычный smooth. К standalone RCS ограничение не применяется, чтобы не терять recoil delta. Это настройка движения мыши, не обещание скрытности от античита. Поддержка обхода VAC не добавлялась.

Проверки: workspace/all-targets 158 passed, 0 failed, 2 ignored (target/legit-tests.log); после финальных уточнений — отдельный yandere_feature, 65 passed (target/legit-final-feature-tests.log). Проверены delay reset/continuous target, humanize acceleration/overshoot, recoil delta/reset и command gate без aimbot. Новые поля профиля используют serde(default). Проверка стрельбы, native recoil и seed в игре остаётся открытой; игра не запускалась.

Legit release: target/legit-final-build.log — success; loader PE/TLS validation пройдена. Обе Desktop-копии заменены; SHA256: CE8A9F08C5F7CBD37178A95B5B330306AAD9649AA16017018B03B18FAEEFB43F.

### Архив 1.zip: совместимость diagnostic mapper

Read-only просмотр C:/Users/dmitr/Downloads/1.zip, без извлечения/запуска build.py или чужого кода. В mapper.cpp явно указан self-process diagnostic mapper для одного pinned raw image, не универсальный PE loader. Привязки: fixed base 0x212C3300000, image size 0x5001000, entry RVA 0x29C6127, фиксированные exception/TLS/CRT RVA и SHA256 raw image. Relocations отсутствуют, требуется точный base. tls_bridge.cpp обслуживает initial thread; mapper.cpp прямо отмечает отсутствие full thread lifecycle integration.

CMake требует внешние run/cs2_212C3300000.bin и run/imports-recovered.txt; в архиве этих файлов нет. Отдельно найден Downloads/1/runtime-data/cs2_212C3300000.bin, 83890176 bytes; imports-recovered.txt поиском Downloads/проект не найден. Generated initializer/TLS recovery привязан к тому же снимку. Подставлять вместо него установленный client.dll или переносить эти константы в Yandere некорректно. Архив не подтверждает совместимость с Valve/VAC. Исходный архив и текущий рабочий loader не изменены; обновление snapshot-specific recovery не выполнено.

Найденный raw image имеет ожидаемый исходниками SHA256 3224604483481C57A18CCFB20448A5E634A9583421ABFAC3A2712BBA5CC77F27: это тот же pinned snapshot, не свежая замена.
