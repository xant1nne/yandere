Leek

# yandere — ревизия существующих функций

Дата: 02.12.2026. Проверено текущее рабочее дерево поверх `a1eaa67642715d99a1798a1ae10b7fc6af76ce79`, включая незакоммиченные предыдущие изменения.

Область: ESP/Visuals, movement, inspect/skins, loadout и ESP preview. Combat по Его указанию оставлен на конец и не ревизовался как готовая функция.

**Границы:** чтение исходников, поиск цепочек вызовов и сверка каталогов Python-скриптом. Сборки, компиляция тестов, запуск DLL и внутриигровые проверки не выполнялись. Код приложения в рамках этой ревизии не менялся. Наличие backend означает наличие реализации, а не подтверждённую работу на актуальном билде.

## Матрица состояния

| Группа | Что реально присутствует | Статус |
|---|---|---|
| Player ESP | Enemies/Allies: box, skeleton, name, health, ammo, weapon text, flags | Есть цепочка snapshot → projection → shared renderer; нужна runtime-приёмка |
| Local ESP | Вкладка Local | Ошибочно использует Allies; отдельная реализация не подключена |
| Dropped weapons | Кэш сущностей, текст, дистанция, цвет | Есть backend; groups/display не используются, кэш устаревает до 300 ms |
| Postprocess | Цветокоррекция, пресеты, gamma, bloom, vignette, motion blur | Есть DX11 backend и shader constants; GPU-результат не проверен |
| World | Материалы, world tint, sky/fog/light overrides, fire area | Есть отдельные backend-пути; зависят от ABI/build guard, записи и успешных hooks |
| Weather | Нативные particles/wetness/lightning и рисуемый fallback | Есть реализации; переключение и отсутствие дублирования требуют runtime-проверки |
| Часть Visuals controls | Trajectory, warnings, C4 timer, crosshair, scope, velocity counter | Состояние UI есть; потребителя этих настроек в активных путях не найдено |
| Movement: bhop | Обработка команды и снятие jump events | Работает по Его сообщению; текущая новая версия отдельно не проверялась |
| Остальной movement | Autostrafe, mini jump, edgejump, jumpbug | Код есть; по Его сообщению не работают. Не объявлять готовыми |
| Skin changer | Weapons/knife/gloves/agent, paint/wear/seed/StatTrak/name, restore/rebuild | Есть native backend и FrameStage 7; нужна проверка в игре |
| Inspect | Собственный DX11 mesh renderer, вращение, pitch, zoom, paint textures | Частичная реализация; asset coverage и параметры не соответствуют всему UI |
| Stickers | Поля конфигурации, пять кружков в inspect | Редактирование/наложение пользовательских стикеров не подключено |
| Loadout | T/CT selector, четыре плитки, агент-превью | Навигационный макет; это не отдельные loadout-конфигурации T/CT |
| ESP preview | Встроенные Phoenix/SAS, кости и общий draw_target | Есть рендер; данные, геометрия и Local selection не полностью соответствуют live ESP |

## Первоочередные дефекты

### R01 — нет доступного opt-in записи после изменения defaults

`src/config/src/settings.rs`, `src/render/src/menu/core.rs:2660`, `src/feature/src/combat/cmd.rs:11`, `src/feature/src/changer/econ.rs:785`.

В предыдущих правках default `misc.allow_writes` исправлен на false, но в активном меню нет тумблера этой настройки. Movement и native skins требуют true; на новом профиле включение bhop или Changer само по себе не разрешает backend. Флаг можно задать через профиль, но нормальный UI-путь отсутствует. Это регрессия интеграции предыдущих исправлений, а не основание вернуть default=true.

Критерий исправления: явный opt-in, доступный пользователю; понятная причина блокировки рядом с зависимыми функциями; false при первом старте.

### R02 — один прежний UI-тест несовместим с исправленными defaults

`src/render/src/menu/core.rs:121`: тест skin-browser после нажатия Apply требует `assert!(state.settings().misc.allow_writes)`, хотя Apply этот флаг не включает.

Теперь default=false, поэтому это ожидание не соответствует контракту; при достижении данного assertion тест должен упасть. Предыдущие native portable tests его не запускали, а cross-check лишь компилировал. Отдельно проверить сохранение обоих исходных значений флага.

### R03 — Local редактирует Allies

`src/render/src/menu/core.rs:883,900,1097`.

В подменю есть enemies/allies/local, но `self.subtab.min(1)` превращает Local в слот Allies. Preview получает `enemy=false`; `draw_targets` отдельно local pawn исключает. Отдельной live Local ESP ветки нет. Изменение Local способно изменить настройки Allies.

Критерий: либо отдельный определённый сценарий Local, либо скрытие неподдерживаемой вкладки до реализации; настройки Allies не должны меняться через Local.

### R04 — ложная полнота проверки покрытия моделей

`tools/test_skin_inspect.mjs`, `src/config/src/ui_state.rs:150`, `src/resources/src/weapon_models.rs`.

JS-regex ожидает `SkinItem { def_index: ... category: ...` в одной строке. После форматирования записи многострочные; проверено Python: **0 совпадений**. Поэтому сообщение о прохождении manifest checks не доказывает покрытие каталога.

Независимая сверка: 65 catalog items, 88 пар `(definition, legacy)` в model index. Для **19 предметов категорий 0–2 нет ни одного из двух вариантов модели**:

- Zeus x27 (31).
- Stiletto (522), Nomad (521), Flip (505), Gut (506), Huntsman (509), Falchion (512), Bowie (514), Shadow Daggers (516), Ursus (519), Navaja (520), Paracord (517), Survival (518), Classic (503), Kukri (526).
- Hand Wraps (5032), Bloodhound (5027), Hydra (5035), Broken Fang (4725).

В локальном `src/resources/assets` есть manifests, но **weapon_models.bin и weapon_finishes.bin отсутствуют**. Внешние Windows/temp-пути во время этой ревизии не проверялись; комплектность готовой поставки не подтверждена.

## ESP и Visuals

### R05 — dropped-item controls не доходят до renderer

`src/render/src/menu/core.rs:1210`, `src/feature/src/esp/item.rs:61`.

UI меняет groups и display. `draw_dropped_items` читает только enabled/max_distance/color и всегда рисует текстовую подпись с дистанцией. Фильтр групп и режим icon/text в этом backend отсутствуют.

### R06 — предметы между обновлениями кэша проверяются не полностью

`src/feature/src/esp/item.rs:80,140–150`.

Каждые 300 ms сохраняются origin и identity. На кадре перепроверяется только identity; owner и позиция больше не читаются. Подобранное оружие может оставаться на старом месте до следующего discovery, если identity не изменилась. Движущийся dropped item тоже проецируется из старой позиции.

### R07 — переключатели без обнаруженного активного backend

`src/render/src/menu/core.rs:1235–1252`.

Grenade trajectory/warnings, C4 timer, custom crosshair, scope overlay и velocity counter доступны в актуальной странице. Для соответствующих настроек найдены UI/config references, но не исполнение/отрисовка в активных feature paths. Надпись «Only controls with a real backend» перед draw_visuals_real не соответствует этому набору.

Не путать с реализованным fire-area overlay. Также player chams settings используются в preview материала, но цепочка применения enemy/team/local/weapon/arms chams в игре в проверенных feature/core/app путях не найдена. Наличие старой конфигурации не делает player chams готовыми.

### R08 — коллизия анимации HP по entity index

`src/feature/src/esp/player.rs:19,130`.

HEALTH_ANIM имеет 65 элементов, но PlayerSnapshot.index приходит из общей EntityList. Все индексы >=64 обрезаются к одному слоту 64. При таких индексах несколько pawn используют общее состояние плавного HP. Слот также не привязан к serial/spawn объекта.

### R09 — скелет снова делает много системных копирований

`src/core/src/systems/bone.rs:114–126`, `src/core/src/utilities/memory.rs`.

После предыдущего изменения `read_unchecked` вызывает ReadProcessMemory. read_positions сначала проверяет диапазон, затем делает отдельную копию на каждую из 24 костей. Комментарий про один range check не означает одну bulk-copy. Это подтверждённая структура затрат; её влияние на FPS здесь не измерялось. Планировать одно ограниченное копирование массива и дальнейшую обработку локальных байтов, сохранив проверку ошибок.

### R10 — spectator данные отфильтровываются до observer-проверки

`src/core/src/systems/state.rs:312`, `src/core/src/systems/pawn.rs:83`.

refresh сначала требует Pawn.fields, а fields возвращает None при health<=0 или life_state!=0. Затем только проверяется observer target. Обычные мёртвые spectator pawn до этой ветки не доходят. Это влияет на spectator HUD; runtime-представление observer entities текущего билда нужно подтвердить.

## Movement

### R11 — fallback существует, но не вызывается

`src/feature/src/movement/impls.rs:425`, `src/feature/src/combat/cmd.rs:75`, `src/app/src/lib.rs`.

Поиск по всему src нашёл только определение tick_fallback, без вызовов. Значит при неработающем command hook описанный SendInput fallback не запускается. Сам command dispatcher movement вызывается до combat-логики: работоспособность movement не требует готового combat.

Дополнительно fallback не проверяет allow_writes/build guard и не имеет публичного cleanup-вызова из shutdown. Он сейчас недостижим, поэтому это потенциальный дефект при подключении, а не установленный текущий обход флага.

### R12 — остальные movement требуют отдельной приёмки, не одного общего «works»

`src/feature/src/movement/impls.rs:170–318`.

Autostrafe зависит от mouse delta и записей в input; edgejump/jumpbug — от trace backend, flags и момента изменения команды. Mini jump имеет отдельный путь добавления duck. Статически эти реализации есть, но причина сообщённой неработоспособности без runtime-логов не установлена. Наугад менять оффсеты или объявлять один общий виноватый hook нельзя.

Зафиксировано: **bhop работает по Его сообщению; autostrafe/mini jump/edgejump/jumpbug рабочими не считаются**. Отдельно проверить отпускание duck у jumpbug: внутренний state сбрасывается, но в этой функции нет явной очистки соответствующего бита команды; необходимость зависит от жизненного цикла command input.

## Inspect, skins и loadout

### R13 — Options шире inspect request

`src/render/src/menu/core.rs:2180–2215,2430`, `src/render/src/inspect/skin_inspect.rs:7`.

Request содержит rect/definition/paint/yaw/pitch/zoom/show_model. Wear, seed, custom name, StatTrak, Model FX, Overlay FX и цвет StatTrak туда не передаются. Первые параметры входят в SkinKey native changer и могут применяться в игре, но owned inspect их не воспроизводит; FX остаются UI state.

### R14 — пользовательские стикеры не подключены

`src/render/src/menu/core.rs:2309`, `src/config/src/settings.rs:406–445`, `src/feature/src/changer/econ.rs`, `src/render/src/model/inspect.rs`.

В активном inspect рисуются пять пустых кружков без выбора/данных слотов. В конфигурации stickers есть, но передачи в SkinKey, request и наложения в renderer не найдено. Упоминание transparent sticker gaps в model tests относится к материалам исходной геометрии, а не реализации редактора пользовательских наклеек.

### R15 — loadout не разделён на T/CT и не показывает выбранного агента

`src/render/src/menu/core.rs:1878–2035`, `src/render/src/inspect/preview.rs:102`, `src/render/src/model.rs:1529`.

T/CT меняет только inventory_enemy. Настройки skins.applied/knife/gloves/agent едины. inventory_model передаёт только rect/enemy; renderer выбирает встроенный Phoenix или SAS. Выбранный agent_def_index не попадает в model request. Плитки Weapon/Gloves/Knife/Agent открывают разделы и показывают Default/Equipped/Custom, а не конкретно экипированные предметы на агенте. Полноценный loadout preview поэтому не заявляется.

### R16 — paint fallback отличается от native changer

`src/render/src/model/inspect.rs:343`, `src/feature/src/changer/econ.rs:445`.

Inspect оставляет paint только при compatible(definition,paint) и наличии texture pack; иначе показывает базовый материал. Native changer допускает любой известный paintkit для weapons/knives, строго проверяя совместимость только gloves. Один выбор может применяться native backend, но показываться как base finish в inspect. Процедурные покрытия, wear и pattern seed готовыми к воспроизведению не являются.

### R17 — повторное чтение finish pack в UI-кадре

`src/render/src/menu/core.rs:2449`, `src/resources/src/weapon_finishes.rs:359`.

Для сообщения «Preview: base finish» UI вызывает texture(paint). Этот вызов открывает файл, выделяет Vec и читает PNG; для существующего paint это повторяется каждый готовый кадр inspect. Проверка наличия не должна заново читать содержимое. FPS-потери не измерялись.

### R18 — неограниченный decode внешнего finish и постоянный кэш ошибок

`src/render/src/model/inspect.rs:280,375–386`.

Встроенные в model pack текстуры проходят ограниченный PNG decoder, но отдельно подставляемый finish использует image::load_from_memory без таких limits. Ошибка загрузки сохраняется в failed и для этого key не повторяется: появление корректного pack после ошибки не приводит к автоматической повторной попытке в том же renderer. Нужно определить явную invalidation/retry политику, а не бесконечно повторять дорогое декодирование.

## ESP preview

### R19 — геометрия и данные не полностью совпадают с live ESP

`src/render/src/inspect/preview.rs:624–688`, `src/feature/src/esp/player.rs:97–125`.

Общий draw_target действительно используется. Однако preview строит bbox по projected model bones, live ESP — по origin/collision height с шириной height*0.5. В preview пропущен SPINE_1 при отображении skeleton pairs. Дополнительно live sample выбирается как первый non-local игрок без фильтра Enemy/Team, хотя конфигурация выбирается по request.enemy. Для Allies могут отображаться данные врага.

### R20 — часть настроек ESP существует только в профиле

`src/render/src/widgets/esp_draw.rs:370`.

draw_weapon всегда рисует lowercase weapon text и не читает weapon_type/WEAPON_ICON. Наличие поля или конвертации UI mirror не подтверждает поддержку icon-mode. Preview на общем renderer наследует это ограничение.

## Очерёдность исправления после согласования

1. Явный opt-in записи и актуальный тест defaults: R01–R02.
2. Убрать вводящее в заблуждение поведение Local, неработающие controls и ложный coverage check: R03–R07.
3. Выровнять live ESP и preview, исправить данные/анимацию и проверить стоимость копирований: R08–R10, R19–R20.
4. Отдельная приёмка movement с bhop как подтверждённой исходной точкой: R11–R12.
5. Определить контракт inspect/loadout и согласовать недостающие параметры/ресурсы: R13–R18.
6. Combat — только после этих групп, по отдельному решению.

Неизвестную реализацию/оффсет/сигнатуру искать на профильных форумах и HexUI по Его указанию, сохраняя источник и проверяя применимость к текущему дампу. В этой статической ревизии новые адреса не требовались и не подставлялись.

@Leek_Channel

## Обновление 02.12.2026

Исправления и оставшиеся ограничения этой итерации: [MOVEMENT-STATUS.md](MOVEMENT-STATUS.md).
Новые изменения не компилировались и не проверялись в клиенте по указанию не запускать сборку.
R13–R16 не закрыты полностью: неподдерживаемые элементы обозначены/скрыты,
но отсутствующие preview assets, стикеры и полноценный T/CT loadout не реализованы.
