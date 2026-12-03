# yandere — актуальный роадмап

Обновлено 03.12.2026. Единственный текущий роадмап; предыдущие этапы и результаты сохранены в [аудите](AUDIT.md).

Статусы разделены: наличие кода, успешный тест и подтверждение в игре — разные результаты. Текущие проверки четырёх пунктов: `target/completion-final-tests.log`; сборка: `target/completion-build.log`. Реализованы многоподшаговые movement-команды и native verdict surface marker. Устранение зависаний, корректность AA/Rage и поведение движения требуют проверки новой сборки в игре.

## P0 — зависания и целостность команд

- [x] Private live-command reads избавлены от per-field ReadProcessMemory; from_raw сохраняет guarded entry read, general memory API не ослаблен. Fresh held+pressed bhop/jumpbug transition. Требуются новые runtime timings и проверка server acceptance.

- [x] Live ESP/aim players=0: удалить ложную границу system+0x270, читать allocated chunks целиком; regression со слотами 535/543. Подтверждение новой сборки в игре остаётся отдельным шагом.

- [ ] Воспроизвести bhop freeze на последней сборке и сопоставить `original_total/original_max`, `cm_max`, CRC timings/skips и FPS. В последнем разобранном логе bhop не исполнялся из-за CRC preflight; источник 10+ секундной остановки ещё не установлен.
- [x] Создавать отсутствующие optional buttons/view PB штатными проверенными arena factories; сохранять parent/header и учитывать создание в CRC fingerprint.
- [x] Обходить command preparation при открытом меню, потере фокуса и bhop-only без jump input.
- [ ] Подтвердить эти изменения в игре: покой, удержание прыжка, колесо, приземление, смена карты, death/respawn.
- [ ] Проверить стабильность arena ownership, command/history lifetime, CRC finalization и отключение command features при ошибке.

## P1 — AA, камера и Rage

- [x] Восстанавливать постоянный mouse view и активный input frame вокруг native view resynchronization. AA/Silent требуют установки обоих camera hooks.
- [ ] Подтвердить отсутствие принудительного pitch вниз, рывков и блокировки мыши; проверить first/third person, смерть и spectator.
- [x] Подключить direct closest-hit TraceShape по локальному build 14201 с проверенным ABI, endpoint, shot mask и skip entity.
- [ ] Проверить по новому логу `trace_hit`, `trace_target`, fraction и реальное принятие выстрела сервером. Случай `target blocked` не считать устранённым по fake-ABI тесту.
- [x] Подключить primary shot-history index, presence bit, held/changed/scroll attack и command-tick readiness; добавить weapon-stage/schema diagnostics.
- [ ] Проверить cadence, reload, weapon switch и поддерживаемые классы оружия; исключённые классы не объявлять поддержанными.
- [ ] Заменить collision-AABB HC на проверенную selected-hitbox модель; подтвердить spread/seed parity и damage/hitgroup.
- [ ] Экспериментальный Hide on-shot проверить отдельно. Base/history angle separation не доказывает серверное сокрытие выстрела.
- [ ] Autowall: получить проверенный native penetration/material path. Изолированный `autowall::damage` пока не вызывается runtime (D05).

## P1 — меню, клики и состояние

- [x] Объединить message/polling click в один press latch; сохранить raw-input fallback.
- [x] Очищать stale popup owners при закрытии/смене страницы; согласовать видимую Bind-зону и её hitbox.
- [x] Добавить клик/drag scrollbar и исключить wheel-scroll фона под popup.
- [ ] Подтвердить отсутствие отката галочек, мёртвых зон и зависания UI в игре на разных DPI/разрешениях, после навигации и загрузки профиля.
- [ ] Проверить каждый активный control по цепочке «изменение → сохранение → повторное открытие → runtime reader»; не смешивать это с legacy панелями.
- [x] Вернуть Legit в обе навигации, убрать перенаправление на Players и ограничить панель реально читаемыми настройками. Добавлен regression test навигации/dispatch.

## P1 — movement и настоящий subtick

- [x] Согласовать положительный `leftmove`, float axes, button words и subtick correction.
- [x] Ввести runtime counters `strafe_analog`, `yaw_frames`, `fallbacks`.
- [ ] Подтвердить исполняемый путь стрейфа по runtime counters на новой сборке.
- [x] Реализовать восемь шагов траектории: analog deltas при quantize 0, timed yaw-frame при quantize 1; публикация после AA, сохранение jump/action, пропуск shot commands. Повторная публикация заменяет старые movement/yaw events, не накапливает их; regression test обеих веток.
- [x] Выполнять autostrafe до раннего выхода prediction-bhop; не заменять наземный jump прогнозом приземления.
- [ ] Проверить реальные air-physics параметры и prediction/rollback. Геометрический forecast не считать engine prediction.
- [ ] Проверить bhop, mini jump, edge jump, jumpbug, edge stop, pixelsurf отдельно и в сочетаниях.
- [ ] Для pixelsurf закончить native player-bbox/hull ABI и start-solid semantics; shared trace/camera не менять вслепую.

## P2 — мёртвые пути и неподключённые возможности

Находки, доказательства и ограничения: [AUDIT.md, D01–D10](AUDIT.md).

- [x] D01: удалить 9 корней legacy UI и 2 зависимых helper, осиротевшие константы/поля/импорты.
- [x] D02–D03: вернуть доступный Legit UI и убрать из панели настройки без runtime reader; сохранить старые поля профилей.
- [x] D03, Legit: подключены trigger с delay, отдельный seed-trigger, aim/standalone RCS и humanize; настройки доступны в активной панели. Игровая проверка остаётся открытой.
- [ ] D03: autostop/autoscope/quickpeek/duckpeek/fast-ladder/slowwalk остаются отдельными незавершёнными backend.
- [x] D04: удалить `local_effects` и export без потребителей; отдельный experimental Hide on-shot сохранён.
- [x] D05–D07: удалить mindamage-дубль, изолировать старые autowall/HC/sample модели в `cfg(test)`; live damage/HC сохранены.
- [x] D08: удалить неиспользуемые selectors/wrappers/extrapolate/interpolate, ограничить тестовые History helpers и LagWindow. Активная история/прогнозирование сохранены.
- [x] D09: оставить в каталоге автоматических Lua-событий только `render`/`shutdown`; обновить API-документацию. Ручные custom events сохранены.
- [x] D10: убрать blanket suppression с Menu, устаревшие комментарии и неиспользуемые FFI/вычисления.
- [x] Сохранить активные `place_hud`/`draw_hud_widgets`.

## P2 — сохранённые открытые направления

- [x] Inspect: явный вход по weapon card без восстановления из профиля, увеличенный viewport и прокручиваемая лента compatible skins; восстановлены 329 native-UV textures с проверенным INDEX. Игровой визуальный тест и процедурное покрытие/wear/seed остаются отдельными задачами.

- [x] Wallbang chams: 20 KV3 definitions, native GeneratePrimitives integration, primary/secondary/overlay, player/ragdoll/viewmodel presets и полный RGBA. Регрессионные тесты selection/appended ranges; игровой результат ещё не подтверждён.
- [ ] Проверить material availability и видимость всех chams layers в игре; отдельно thirdperson attachments, preview alias и dropped-item presets отсутствующие в текущем host schema.

- [ ] Локальный neverlose reference: movement-поиск обнаружил air_strafe/jump_bug только в config/menu; backend пока не найден. Chams reference — отдельный D3D renderer/mesh pipeline, перенос целиком ещё не выполнен. Наличие MaterialOverride в preview не доказывает live player chams.
- [x] Дополнительный проход: mouse view читается до native camera construction; weather сбрасывает quaternion при выключении wind; jumpbug очищает jump events перед duck и stale duck/jump timeline при приземлении. 66 feature tests passed; отсутствие AA jitter и эффект в игре не подтверждены.

- [ ] Погода/lightning/lighting: подтвердить resource lifecycle, реальные вызовы/tint, отключение и восстановление при disconnect/map change. Установка hook не доказывает видимый эффект.
- [ ] Thirdperson: препятствия, radius/hull, scope, respawn и восстановление исходного состояния; текущий ray-based отступ не равен полноценному hull sweep.
- [ ] ESP/chams/removals/dropped items: проверить текущий клиент и разные player classes.
- [ ] Skin/inspect: проверить icons/device reset, finish, wear/seed/stickers, T/CT loadout и agents. В preview stickers явно не реализованы.
- [ ] Models/assets: проверить полноту каталога и переносимость pack на другой компьютер; наличие EXE не означает embedded assets.
- [ ] Recorder: tick gaps, map mismatch, pause/seek/step/scrub и сохранение маршрута; autosave не считать готовым по placeholder.
- [ ] Profiles/HUD: миграции, атомарное сохранение, позиции на разных разрешениях и отсутствие stale mirror overwrite.
- [ ] Loader/lifecycle: READY, unwind/TLS, cleanup, DX11 resize/fullscreen, повторная загрузка и восстановление всех scoped mutations.
- [ ] При изменении игры повторять class-qualified offsets/signatures/ABI аудит; текущие константы привязаны к build 14201.

## Проверки следующей реализации

Для каждого исправления: воспроизводимый дефект → минимальная правка → подходящий regression test → сборка по разрешённому scope → отдельный runtime результат. Дедкод-аудит не закрывает P0/P1 и не обещает прирост FPS от удаления неисполняемого кода.

## Surface crosshair — визуальный пример

- [x] Read-only world-space quad по closest-hit trace и реальной нормали; fill/outline/size/glow, default off.
- [x] Sampling в client stage, кэш и projection в Present; startup binding без signature scans на первом toggle.
- [ ] Подтвердить положение и перспективу маркера в игре, в том числе на наклонных поверхностях.
- [x] Подключить native material/weapon verdict: параметры текущего оружия, зелёный при выходе с damage > 0, красный при остановке, серый при неизвестном результате. Это первая поверхность, не Rage autowall до цели.
- [ ] Подтвердить verdict на разных материалах/толщинах в игре. При native reallocation backend прекращает запросы; destructor ABI не выдуман.


## Четыре пункта: текущая реализация

- [x] Убрать lazy world-trace scans из игрового callback: binding на initialization worker.
- [x] Убрать зависимость сохранения mouse view от try_settings в camera hook; atomic policy + запрос перед AA/Silent записью.
- [ ] Подтвердить bhop freeze и AA/Rage новой игровой проверкой.
- [x] Восемь timed movement шагов, ограничение числа событий, повторная публикация без накопления; тесты quantize 0/1. Горизонтальный air-accel forecast не является engine prediction/rollback.
- [x] Native penetration wrapper подключён к surface marker; inline storage проверяется до/после вызова, неожиданный lifecycle даёт unknown и останавливает backend.
- [ ] Игровая проверка всех четырёх пунктов пользователем; source/tests/build не закрывают этот пункт автоматически.

