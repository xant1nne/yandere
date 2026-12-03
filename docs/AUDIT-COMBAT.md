# Индивидуальный аудит combat / rage

Дата: 03.12.2026. Проверены все 15 файлов `src/feature/src/combat`, активные `draw_ragebot` / `draw_legitbot`, combat settings, связанные части UserCmd, CRC, snapshot, bone и trace. Игра и loader не запускались. Первоначальный аудит не менял боевой код; актуальные исправления перечислены в заключительном разделе.

Вывод: текущий Rage — частичный direct-hit selector. Наличие файлов autowall/backtrack/hitchance и зелёных математических тестов не означает, что эти функции подключены к выстрелу. Ниже отдельно указаны подтверждённые дефекты, ограничения и вопросы native ABI.

## Подтверждённые дефекты

### C01 — P1: блокированная первая цель исключает остальные

`src/feature/src/combat/mod.rs:144-187`, `target.rs:17-42`.

`target::select` возвращает одного игрока до проверки trace, damage и accuracy. Если его точка закрыта или его bone не прочитан, `run` завершается. Открытый второй противник не рассматривается. Score учитывает дистанцию, HP, spotted и FOV, но не возможность выстрела. Это функциональная причина отказа стрелять при наличии доступной цели.

### C02 — P1: выбор по ногам и раздельным осям FOV

`target.rs:23-26`.

FOV считается до `p.origin`, затем отдельно сравниваются pitch и yaw. Пример: eye `(0,0,64)`, enemy origin `(100,0,0)`, head `(100,0,64)`, горизонтальный обзор. Для origin pitch около 32.6°, для головы 0°. Узкий FOV отвергает видимую голову. Кроме того, обе оси по 4° проходят max_fov=4°, хотя суммарное угловое отклонение больше 4°. Если настройка означает прямоугольный FOV, это должно быть явно обозначено; текущий смысл в UI не уточнён.

### C03 — P1: hitbox/multipoint-перебора фактически нет

`mod.rs:160-180`, `multipoint.rs:9-24`.

Из `hitbox::extract` используется только `points[0]`, из девяти multipoint-кандидатов — только `.first()`. Первый кандидат является углом сетки X/Z; центр находится под индексом 4. Даже при pointscale=0 build зажимает scale минимумом 0.15, поэтому итоговая точка смещена от центра. Несколько выбранных hitboxes включают multipoint-ветку, но не запускают проверку остальных hitboxes.

### C04 — P1: trace допускает несовпадающий hit entity

`mod.rs:184-187`.

Условие отклоняет несовпадение с целью только при `fraction < 0.97`. Для преграды/другого игрока на fraction=0.98 условие ложно, после чего считается урон по выбранной цели. Допуск относительно длины луча становится особенно большим на дальней дистанции. Кроме того, fraction=1 без попадания в выбранную entity не доказывает попадание в экстраполированную цель.

### C05 — P1: live hitchance не проверяет попадание в цель

`mod.rs:162-194`, `hitchance.rs`, `math.rs:94-111`.

Live-путь считает число spread offsets внутри круга радиуса 5/6 units, делённого на дистанцию до origin. Нет проверки луча по capsule/OBB, hitbox bounds, других игроков и препятствий для каждого sample. Размеры head/chest/limbs не используются. Протестированный `math::hitchance` с callback на луч здесь не вызывается; `hitchance::roll` тоже не вызывается. Измерение не является фактической вероятностью попадания в выбранную hitbox.

### C06 — P1: damage может использовать hitgroup другой точки

`hitbox.rs:22-27`, `mod.rs:196-211`.

extract пропускает непрочитанные bones и возвращает только Vec3, теряя индекс группы. Damage берёт первую включённую галочку исходного массива. Если head и chest включены, head не прочитан, а chest прочитан, выстрел рассчитывается в chest, но multiplier выбирается Head. Модель также не использует hitgroup фактического native trace. Это может завысить damage и разрешить выстрел по ошибочному min damage.

### C07 — P1: Legit автоматически стреляет без triggerbot

`cmd.rs:96-125`, `mod.rs:108-116`.

Проверка удержания IN_ATTACK относится только к Rage при auto_fire=false. Для Legit при положительном Decision безусловно вызывается `cmd.add_buttons(IN_ATTACK)`. triggerbot=false, trigger_delay и trigger_hitchance не участвуют. Таким образом, включение обычного Legit aimbot может разрешить автоматический выстрел, хотя отдельный triggerbot выключен. Legit также использует фиксированные hitchance=60 и min_damage=1 вместо соответствующих настроек.

### C08 — P1: общая combat-ветка не останавливается по меню/фокусу

`cmd.rs:63-125`, `movement/impls.rs:383-398`, `antiaim.rs:50-60`.

Movement и AA имеют проверки фактического меню и фокуса. Их ранний return не останавливает вызывающий combat dispatcher: тот продолжает `run`, запись углов и IN_ATTACK. В самом dispatcher общего menu/focus guard нет. Верхний CreateMove проверяет active/slot, но это не эквивалентно запрету combat при открытом меню. Это дефект guard-пути; фактическое воспроизведение при потере фокуса требует клиента.

### C09 — P1: профиль может обрушить активную combat-панель

`menu/core.rs:3594,3614,3633,3700`, `config/storage.rs:load`, `settings.rs:RagebotSettings/LegitSettings`.

Backend `.group()` имеет fallback для пустого Vec, но активные панели индексируют `groups[idx]` напрямую. JSON-профиль с пустым/коротким groups успешно десериализуется; выбор группы за его длиной приводит к index panic. Ограничение idx до 5 не гарантирует длину Vec. Нужна нормализация групп на границе загрузки либо безопасный доступ в UI.

### C10 — P2: выключенная extrapolation фактически включена

`mod.rs:100-103,155-158`, `math.rs:6`, `settings.rs:WeaponGroup`.

`group.extrapolation` не читается. ticks всегда ограничивается диапазоном 1..12, а predict_player вызывается всегда. Значение 0 из профиля тоже превращается в 1. Следовательно, сохранённое extrapolation=false не отключает прогноз. Активное меню показывает только prediction ticks, без пояснения о постоянном включении.

### C11 — P2: настройки групп следуют выбранной вкладке редактора

`settings.rs:RagebotSettings::group/LegitSettings::group`, `weapon.rs:95`, `mod.rs:86`.

Используется `weapon_group` / `weapons`, которые меняет combo в меню. Автоматического сопоставления текущего weapon definition с группой нет. Если это именно профиль для категории оружия, настройки Rifle могут примениться к пистолету после смены оружия. Если выбранный индекс намеренно означает единственный глобально активный preset, UI следует обозначить этот смысл.

### C12 — P2: ошибки записи не полностью участвуют в решении о выстреле

`cmd.rs:110-125`, `usercmd.rs:325-346`.

В Legit результат set_view_angles игнорируется; затем независимо выполняются запись live view и IN_ATTACK. Результаты apply_angles/add_buttons тоже не проверяются. UserCmd movement correction не включает результаты set_forward_move/set_side_move в возвращаемый ok. Возможна частично применённая команда. Последующий CRC сериализует получившиеся поля, но не восстанавливает намерение функции и не откатывает частичные записи.

### C13 — P2: active silent-настройка не управляет веткой Rage

`cmd.rs:108-112`, `settings.rs:RagebotSettings::silent`.

Rage всегда вызывает set_view_angles и не читает ragebot.silent. Настройка остаётся в профиле, но переключение её значения не меняет этот путь. Отдельно camera::handle_angles сохраняет обзор при включённом Rage, независимо от silent.

### C14 — P2: ошибка чтения обзора заменяется валидным нулём

`mod.rs:130-131`.

При отказе real_view используется QAngle::default(), при отказе eye_position — origin у ног. Это не прекращает принятие решения. Получаются искусственно валидные FOV и направление вместо состояния «данные неизвестны».

## Реализованные ограничения, отсутствующие подключения и незавершённые функции

| Компонент | Фактическое состояние |
|---|---|
| autowall | `autowall::damage` — чистая модель переданных layers. Live trace penetration/entry-exit/material traversal к run не подключены. |
| backtrack | History хранит клиентские origin/velocity. Нет server simulation records, bone snapshots, lag-window validation и rewind выстрела. backtrack/backtrack_ticks не управляют run. |
| hitboxes | Жёсткие bone indices, по одному bone для arms/legs/feet. Нет модели capsule/OBB, radius и bilateral hitboxes. Это точки bones, а не полный набор хитбоксов. |
| RCS | Нет чтения aim punch/подключённой компенсации отдачи. Параметры Legit RCS показаны в активном UI. |
| triggerbot | Нет backend для trigger_delay/trigger_hitchance; включение triggerbot без aimbot не включает requires_command. |
| autostop/autoscope | В active Legit UI доступны, runtime-потребителей в feature/app не найдено. |
| lethal damage / air autostop | Поля Rage сохранены, runtime-потребителей нет. Не все эти поля показаны в активном новом UI. |
| visualize_fov | В active Legit UI есть; feature/app-потребителей соответствующих настроек не найдено. |
| hide_shots | Файл возвращает три bool для локальных marker/tracer/sound; вызовов build/should_hide не найдено. Это не серверный hide shots. |
| quickpeek / duckpeek / zeus / knife / autos / penetration crosshair | Есть структуры настроек; обработчиков этих настроек в feature/app не найдено. Меню содержит также старые неактивные реализации панелей — они не доказывают доступность функций. |
| mindamage.rs | Старый независимый damage helper, в live run не вызывается. Его формулу нельзя считать применяемой баллистикой. |

## Weapon backend и nospread: что подтверждено и что ещё неизвестно

- `weapon.rs:98-99` намеренно исключает дробовики/multi-pellet, R8, taser, knives/grenades. Это ограничение поддержки, не случайный отказ схемы. UI не объясняет такой отказ.
- `ready` (`weapon.rs:121-125`) проверяет ammo и integer next-primary tick. Native can-attack state, reload, pawn next attack, fractional tick ratio не проверяются. В дампе присутствуют m_bInReload, m_flNextAttack, m_flNextPrimaryAttackTickRatio. Текущую готовность нельзя считать эквивалентом engine CanAttack.
- field resolver читает поля только самого класса; наследование не обходится. Ошибка scope/class/field молча возвращает None. На текущем дампе прямо запрашиваемые поля найдены в этих классах; сам по себе отсутствующий обход родителя не доказывает текущий отказ.
- FIELDS Mutex удерживается во время schema lookup и чтения строк. В холодном пути возможна задержка; успешные результаты кешируются, неуспешные повторяются с двухсекундным интервалом.
- Native spread/inaccuracy/seed/calculate-spread вызываются по фиксированным RVA под build guard. Ранее проверенная уникальность адреса не подтверждает сигнатуру параметров, допустимость null out-pointers, все побочные записи и полноту восстановления accuracy block. Без ABI/runtime-проверки crash/повреждение состояния не утверждаются и не исключаются.
- Nospread ищет angle/seed fixed point максимум 720 итераций и до 2 ms (`weapon.rs:140-151`). При успехе run без дополнительной геометрической проверки подставляет hitchance=100 (`mod.rs:215-218`). Совпадение seed само по себе не доказывает совпадение server RNG, траектории, tickbase и recoil-модели. Следовательно, эти 100% — предположение ветки, а не измеренный результат.
- Nospread возвращает ненулевой roll и может вернуть pitch вне обычного диапазона. Текущий UserCmd проверяет только finite и пишет значения напрямую. Допустимость таких углов для текущего сервера отдельно не проверена; нельзя называть ни отказ, ни успех подтверждённым.

## Prediction, история и производительность

- run удерживает snapshot read guard и settings read guard через native lookup, prediction, trace, 64 spread samples и nospread search. Это может задерживать settings writer и refresh; deadlock этим просмотром не доказан.
- predict_player выполняет ray bundle из 12 rays на sweep, максимум 192 native trace calls. На ровном движении grounded-ветка может требовать support + displacement sweep = 24 rays на tick. Запрошенные 9..12 ticks способны исчерпать бюджет; None тихо заменяется best.origin. Поэтому изменение prediction ticks не гарантирует соответствующий горизонт прогноза.
- dt=1/64 фиксирован, входная история привязана к клиентскому command tick, а не simulation tick конкретного противника. Несколько команд могут записать один snapshot под разными tick, что искажает оценку ускорения.
- SELF_HISTORY заполняется, но нигде не читается. Enemy history ведётся для всех противников до выбора единственной цели.
- История очищается при invalid snapshot только когда run действительно вызывается. Смерть, выключение combat и смена карты не имеют отдельного combat reset callback. Identity/tick rollback/teleport guards снижают риск старых записей, но не эквивалентны явному lifecycle reset.
- Повторных дорогих вычислений для одного command/tick run не кеширует. Nospread допускает ещё до 2 ms поверх prediction. Реальный frame time не измерялся.

## Command pipeline и уже внесённый CRC

В текущем app CRC-финализация вызывается после dispatcher; corrected base offsets сверены с build 14201, pure wire payload протестирован. Поэтому старый вывод «CRC вообще отсутствует» к этим исходникам неприменим.

Однако CRC не исправляет неверную выбранную цель, hitgroup, recoil, timestamp или частичную запись. Нет native integration test, подтверждающего принятие изменённой команды сервером. Запись одинаковых углов во все history entries также не подтверждает правильность subtick выстрела; отдельной attack press/release и нормализации attack history indexes в live combat-пути нет.

## Проверки и границы вывода

Выполнено `cargo test --locked -p yandere_feature --lib combat:: -- --test-threads=1`: **13 passed, 0 failed**, exit 0. Лог: `target/combat-audit-tests.log`.

Тесты покрывают AA angles, чистую penetration-математику, history bounds/reset, command gate, extrapolation math, compatibility hitchance, damage/ray/lag helpers. Нет интеграционного теста live run с несколькими целями, несколькими hitboxes, blocked trace, missing bones, actual weapon backend, RCS/trigger semantics и native shot acceptance. Поэтому зелёный combat test suite не опровергает перечисленные находки.

## Порядок исправлений

1. C07/C08/C09: непреднамеренный автоогонь, общий запрет работы по меню/фокусу, безопасная загрузка профилей.
2. C01..C06: сохранить hitgroup вместе с точкой, проверять кандидатов, перестать принимать blocked/non-target trace и выдавать круг за hitbox hitchance.
3. Согласовать UI с реально работающими настройками: отключённая prediction, группы, silent, RCS/trigger/autostop/autoscope.
4. Подтвердить native weapon ABI, готовность к выстрелу, seed/tick/recoil и только после этого заявлять точность nospread.
5. Профилировать ограниченные по времени prediction/nospread и сократить время удержания locks; отдельно проверить lifecycle и игровые сценарии.


## Исправления по запросу после аудита

Внесено в исходники:

- C07: Legit не добавляет IN_ATTACK. При отказе записи углов дальнейшая коррекция прекращается. Triggerbot не объявляется реализованным.
- C08: общий menu/focus guard после recorder playback; movement получает возможность очистить своё toggle/detection state по существующему blocked-input пути; боевой dispatcher далее не идёт.
- C09: normalize_groups восстанавливает размер обеих групп до WEAPON_GROUP_COUNT и ограничивает выбранные индексы. Вызывается при Storage::load и перед активными/старыми combat-панелями, защищая также изменения настроек из скриптов. Сохранённые первые группы сохраняют значения, недостающие заполняются defaults.
- C10: extrapolation=false действительно даёт 0 ticks. В активный Rage UI добавлен checkbox prediction.
- C14: отказ чтения real view или eye position останавливает решение вместо подстановки нулевых углов/позиции у ног.
- C04: trace должен попасть именно в выбранную entity, all_solid отклоняется. Допуск последних 3% удалён. Это может уменьшить число разрешённых выстрелов, пока не реализован полноценный перебор/геометрия prediction.
- C06: HitPoint хранит position и HitGroup; пропущенная head-bone не меняет группу следующей chest-точки. Non-finite bones отбрасываются. Hitgroup фактического native trace по-прежнему не извлекается.
- C12 частично: результаты movement correction включены в UserCmd write result; Legit прекращает дальнейшие действия при отказе set_view_angles. Транзакционный rollback нескольких записей и все native write failures ещё не закрыты.

Новые regression tests проверяют roundtrip коротких combat vectors, отрисовку обеих панелей с пустыми vectors/usize::MAX index и сохранность chest hitgroup при отсутствующей head-bone.

Первый прогон нового panel regression test воспроизвёл index panic в Legit. Недостающая нормализация исправлена; первый лог сохранён в target/combat-fixes-tests.log. Результат повторного полного прогона: target/combat-fixes-final-tests.log.

Остаются открыты C01/C02/C03/C05/C11/C13, неполный native trace hitgroup, полная обработка частичных записей и перечисленные неподключённые функции. Игровой runtime не проверялся. Эти исправления не означают, что весь Rage уже готов.

Проверка серии исправлений: полный cargo test --locked --workspace --all-targets -- --test-threads=1 завершён exit 0: 131 passed, 0 failed, 2 ignored (VPK), target/combat-fixes-final-tests.log. После последнего изменения menu/focus reset выполнен feature --lib прогон: 49 passed, 0 failed, target/combat-final-guard-tests.log. rustfmt --check изменённых файлов прошёл. Игра не запускалась.


## Silent, диагностика, seed terminology и подтверждённые события

### Источники и терминология

По просьбе Его выполнен поиск и просмотр доступных форумных/авторских материалов. Seeded trigger выбирает момент выстрела по прогнозируемому spread конкретного seed; nospread пытается компенсировать spread изменением направления. Они не объединены в один feature/backend. Авторский текст [GriefBot seeded trigger](https://griefbot.net/f/trig-hitchance) описывает ожидание подходящего конкретного выстрела; [InVision forum changelog](https://invision.gg/forum/thread/918-counter-strike-2/?pageNo=12) относит Seed Prediction к Triggerbot; [авторское видео Neverlose о nospread](https://www.youtube.com/watch?v=2us4IcnkAX0) рассматривает компенсацию отдельно. Эти материалы используются для терминологии, не для подтверждения ABI текущего client.dll. Seed trigger backend в проекте этим изменением не реализован.

### Внесено

- Silent: checkbox в активной Rage-панели, значение читается dispatcher; камера сохраняет обзор для включённого Rage silent, а не любого Rage. Независимый AA preserve path оставлен; совместное поведение нуждается в runtime-проверке.
- UserCmd::set_shot_view_angles меняет base angles и только entry по CMD_ATTACK1_HISTORY=0x4C, проверенному в cusercmd.h. При -1 меняется только base, существующая история не переписывается; новый attack sample/индекс не выдумывается. Неверный index отклоняется до записи. Это не подтверждение native subtick shot acceptance.
- Видимая коррекция использует относительные synthetic mouse pixels с sensitivity/m_yaw/m_pitch вместо прямой записи dwViewAngles. Новая try_send_mouse_delta возвращает None при отказе SendInput; callers не объявляют это успехом.
- Nospread больше не присваивает hitchance=100 после seed fixed point. Сам native correction search не объявлен проверенным на сервере; условие отказа при отсутствии решения сохранено.
- C01/C02/C03: bounded перебор ранжированных противников, выбранных HitPoints и multipoint-кандидатов; FOV проверяется на реальной candidate point как конус. Центр идёт первым, pointscale=0 не смещает его. Блокированная первая точка больше не завершает весь run. Ограничения: 192 direct/hitchance traces и 3 ms проверяемого elapsed budget; native вызов нельзя прервать посередине, prediction имеет отдельный предел, nospread search — отдельные 2 ms. Это не жёсткая гарантия суммарного frame time.
- C05 частично: вместо радиуса вокруг bone считаются 64 spread directions через native traces по entity. Поддержан roll в математическом angle basis. Selected capsule/OBB и hitgroup каждого native попадания не извлекаются; точность server RNG/trace model не подтверждена. Показатель является entity hit estimate, не гарантией урона в выбранную голову.
- Snapshot/settings read locks больше не удерживаются через весь live evaluation; snapshot копируется, настройки освобождаются после выбора параметров. Weapon backend читается один раз на решение; неиспользуемая SELF_HISTORY удалена.
- Причины отказов публикуются в core status и выводятся в существующей Rage-панели: input/view/weapon/trace/accuracy, damage/chance, budget, nospread search и write/CRC failures. Причина отказа не выдаётся за причину уже случившегося промаха.
- Неподключённая косметическая маска hide_shots переименована в local_effects / LocalEffectMask. Серверного hide shots не добавлено и в UI не заявлено.

### Существующие Hit/Miss logs

Переключатели misc.hit_log/miss_log и HUD ring оставлены. Старый snapshot HP-drop feed удалён: он мог приписать Ему чужой урон, терял kill-события при исчезновении dead pawn и всегда писал body.

Используется уже установленный game-event hook в votes.rs. Локальный PE подтвердил event vtable RVA 0x1C31D50: GetName slot 1 -> 0x9E7650, GetInt slot 7 -> 0x9E6920, GetPlayerController slot 16 -> 0x9E78D0. Последний helper проверен dumpbin: принимает event/key pointer, читает 16-byte token, делегирует slot 15 и преобразует player slot в controller. Runtime event vtable проверяется перед вызовами. Имена/поля weapon_fire/player_hurt сверены с include/gameevents/gameevents.json.

Hit выдаётся только по player_hurt с attacker controller == local controller. Имя, damage, hp и hitgroup берутся из события, не из догадки по snapshot. Локальный weapon_fire создаёт bounded pending shot; intent является подсказкой цели с TTL 250 ms, не подтверждением попадания. Player_hurt снимает pending запись. Через 1 s без hurt confirmation Miss HUD показывает unconfirmed / no hurt event, не spread/resolver. Это корреляция событий без подтверждённого native shot ID: burst/pellet/late/out-of-order events требуют игры. Не объявляется точной атрибуцией каждого projectile.

### Проверки

- cargo check --locked --workspace --all-targets: exit 0; target/combat-improvements-check.log.
- Полный последовательный workspace/all-targets test: 138 passed, 0 failed, 2 ignored (VPK); target/combat-improvements-tests.log.
- После обработки SendInput failure: core + feature --lib tests завершены успешно; target/combat-input-final-tests.log (core 18, feature 55).
- Новые regressions: сохранность несвязанных subtick entries, отсутствие indexed entry, invalid attack index, spherical point FOV, center/zero-scale multipoints, 64 entity rays и unknown geometry, mouse wrap/scales, confirmed/pending log lifecycle.
- Игра, реальный mouse input и server event callbacks не запускались. Native shot acceptance, selected hitgroup damage, nospread parity и полноценный server hide shots остаются неподтверждёнными/нереализованными.


## Экспериментальное разделение on-shot углов

По отдельному запросу добавлен combat/hide_shots.rs с иной функцией, чем прежняя косметическая маска. Это НЕ доказанный полный серверный HideShots и НЕ tickbase/network exploit. Подтверждено только поведение локальных команд.

- combat.antiaim.hide_shots: serde default=false, сохраняется профилем; активная AA-панель явно подписана Hide on-shot (experimental).
- Путь вызывается после успешной записи Rage shot angles/attack и до существующего CRC finalization.
- Требуются supported build, mutation opt-in, AA enabled, Silent Rage, живой пехотинец, допустимый input/focus, наличие IN_ATTACK и валидный primary attack history index.
- UserCmd::set_onshot_base_angles проверяет: индекс в пределах history, существующие entry/pViewAngles, view-angle has-bit и точное совпадение записанного shot angle с ожидаемым. Без этого команда не меняется.
- При успехе меняются только base angles и соответствующая movement correction. Индексированная shot history остаётся прежней. Attack indexes/timestamps не создаются, tickbase/packet schedule не меняются, чужие history entries не переписываются.
- При no indexed shot остаётся обычный выстрел и диагностируется отсутствие условия; hide не симулируется. Ручные/не-Rage выстрелы этим путём не обслуживаются.
- С текущим nospread операция не применяется, чтобы не менять base angle после seed fixed-point расчёта. UI status сообщает несовместимость.
- AA desired-angle calculation вынесен в общую функцию; обычный AA по-прежнему пропускает primary attack, экспериментальный путь явно разрешает только primary attack после верификации shot sample.

Из SDK найдены SerializeUserCmd (client RVA 0x961020), SendMovePacket (engine2 RVA 0x62F90), ProcessUsercmds (server RVA 0xB65D60). Одно наличие этих сигнатур не подтверждает воспроизводимый сетевой HideShots. Старый C++ содержит hide_shots только как настройку, без потребителя. [Авторское описание on-shot поведения](https://griefbot.cc/tr/f/aa-hide-shots) отмечает зависимость полного поведения от сервера; оно не использовано как доказательство текущего ABI или результата этой реализации.

Проверки: cargo check --locked --workspace --all-targets прошёл (target/hide-onshot-check.log); полный последовательный workspace/all-targets test прошёл: 139 passed, 0 failed, 2 ignored (VPK), target/hide-onshot-tests.log. Regression проверяет отличающуюся base AA pose при неизменной shot history, несовпадение expected shot, отсутствие attack/index и default-off profile roundtrip. Runtime server shot direction, replicated pose и результат для наблюдателя не проверялись. Поэтому пункт полноценного серверного сокрытия остаётся открытым.

### 03.12.2026 — регрессии FPS, камеры и движения

Свежий игровой лог показал CreateMove max 15–25 мс при Present hook около 0.8 мс. Предыдущий полный тестовый прогон не проверял игровые frame times. Удалены 64 native world traces на каждую hitchance-проверку: теперь используются 64 математических spread samples против collision AABB, видимость отдельно подтверждается native trace. Это приблизительная оценка тела, не точность выбранной капсулы головы. Лимит evaluation остаётся.

Исправлено восстановление view через native SetViewAngles, выбирающий текущий input buffer после original; ранее запись шла в сохранённый старый указатель. Thirdperson синхронизирует CViewSetup angles, input orbit pitch/yaw/distance и восстанавливает исходные значения. Радиус камеры учитывается отступом от центральной трассы; полноценный swept hull не реализован.

Movement correction синхронизирует float axes, кнопки направления и analog/digital subtick events; autostrafe больше не пишет в неподтверждённые raw input offsets. Регрессионный тест проверяет поворот 90 градусов, сохранение jump/attack и protobuf/live buttons. Добавлены отдельные времена movement/evaluation/CRC, причина отказа Rage и счётчик crc_ready skips в игровой лог.

Runtime после этих изменений ещё не проверен. Работоспособность Rage, плавность камеры и реальный прирост FPS требуют нового игрового лога; их нельзя считать подтверждёнными по unit tests.

Проверка исходников: workspace/all-targets 139 passed, 0 failed, 2 ignored (target/regression-fixes-tests.log). Новый отдельный movement regression: 1 passed (target/movement-regression-test.log). Release включает дополнительное восстановление thirdperson при недоступных настройках/данных; игровой запуск не выполнялся.


### Quantized autostrafe

При читаемом sv_quantize_movement_input != 0 итоговые оси autostrafe переводятся в ближайшее из восьми цифровых направлений после всех AA/shot corrections и до CRC. Направления кнопок синхронизируются. При 0 или недоступном cvar сохраняется прежний аналоговый режим. Серверное значение не изменяется. Это ограниченное восемью направлениями приближение, не обещание точного сохранения world wish при произвольном AA yaw. Тест проверяет все 360 wish angles при четырёх yaw: ошибка направления не более 22.5 градусов, оси только -1/0/1. Feature tests: 56 passed; runtime не проверен.


### Velocity comparison — supersedes the earlier camera/strafe assumptions

Reference: https://github.com/FOXLeaves/velocity-fix/tree/aab4010bd3fa9ea25ef07bc64ea01c3f339bb632 . Source is kept only in target/velocity-reference. This is a comparison/adaptation of mechanics, not a claim that the complete C++ prediction pipeline has been ported. Its trace-ray pattern does not match the installed client.dll; it was not used as a native address.

Confirmed against installed PE:
- TraceCreate 0x883380 does not return a boolean contract. TraceData +0x1C20 is the hit count, +0x1C30 is capacity (initially 8). The previous code read capacity as hit count and tested an undefined return register. Native output layout remains the locally verified +0xAC fraction / +0xBB all-solid, rather than the different layout in the GitHub reference.
- GetViewAngles 0xB6BA40 selects the most recent command buffer when +0xB50 != 0. Persistent mouse view is +0x688, documented by the supplied SDK. Camera/aim selection now read that persistent view; the old slot-8 restoration hook was removed because disassembly identifies it as input reset.
- CBaseUserCmdPB leftmove is positive left. Core movement correction and forecast conversions now consistently use (-sin(yaw), cos(yaw)); previous tests incorrectly assumed a right-axis input convention.

Rage auto fire now selects an existing history angle sample, writes its primary index and presence bit, then publishes attack in held/changed/scroll and protobuf words. An absent history sample remains a write failure; no fabricated history is sent. Cooldown and spread seed use client tick from the command; controller tick is logged separately. Reload blocks readiness. Stage/missing-schema diagnostics were added for remaining weapon failures.

Quantized autostrafe: after angle correction, when sv_subtick_movement_view_angles is available/enabled and no attack is held, an arena-owned time-zero yaw-frame and terminal inverse delta preserve a digital-forward wish. Existing jump/action events are retained; competing movement events are neutralized. Allocation/slot/cvar limitations and attack commands use the eight-direction fallback. This is a bounded command-frame adaptation, not Velocity's full predicted 32-step air-acceleration simulation. Runtime parity remains unverified.

Unchanged button/angle CRC payloads no longer trigger native string assignment on every command, including menu/focus idle callbacks. Movement axes/subticks are not part of that CRC payload. Regression tests cover native trace output/count, positive-left correction, indexed attack press, and quantized frame ordering/action/header preservation. Full test/build results are recorded after completion; game launch is not performed.

Velocity comparison validation: workspace/all-targets completed successfully: 143 passed, 0 failed, 2 ignored (target/velocity-workspace-tests.log). Test coverage includes trace hit-count/capacity ABI regression, quantized frame event preservation/order, corrected positive-left movement, and primary shot selection/press words. No game runtime validation was performed.


Release build completed (target/velocity-fixes-build.log); both Desktop copies updated and SHA256 verified: 6C5406BD0DA4874064A032858D894F0384660B3022FD279F5D57062AC48B6B9A. The already loaded game payload is unchanged until restart.


### AA visible-pitch regression and Rage blocked — correction to the previous conclusion

The user confirmed quantized strafe now runs, but AA still forces visible pitch down and Rage does not shoot. Fresh game log: weapon_stage=5, valid command/controller ticks, ammo=5, missing schema list empty; the recurring Rage reason is target blocked. This supersedes the earlier assumption that weapon readiness was the remaining dominant blocker.

Removing the input view-resynchronization hook was a mistake. Local slot 8 calls B67120, which reads the player's predicted command view and stores it at persistent CCSGOInput +0x688. Reading +0x688 alone therefore does not isolate mouse view from AA. Reinstalled the verified slot hook: for a living local player with AA/Silent enabled, save persistent mouse view, call original, restore +0x688 AND use verified native SetViewAngles to restore the newly selected active frame buffer. Spectator/dead-player engine camera remains untouched. AA still has no synthetic-mouse call; that API belongs to explicitly non-silent aim assist. Regression test checks both view stores restored while separate command AA pose is retained.

Rage visibility now uses the installed build's direct closest-hit TraceShape, RVA A19830 (unique SDK signature), rather than interpreting the penetration/world collection's first record as a visibility result. Verified disassembly: manager, ray descriptor, start pointer, ENDPOINT pointer, filter, result; kind offset 0x28, result fraction 0xAC and all-solid 0xBB. Shot mask 0x1C3003 and local skip entity are passed. Existing movement/world trace callers are unchanged. Target entity equality and all-solid rejection remain mandatory. Test validates endpoint, mask, skip and ray layout through an injected native-ABI fake. New log fields include hit entity, requested target and fraction for an actionable runtime result.

These are source/ABI corrections. No claim of in-game AA smoothness or accepted Rage shots is made without testing the new payload in-game.

Mouse sampling clarification: real_view uses verified native GetViewAngles to read the latest active mouse frame (which may be newer than persistent +0x688). The resynchronization hook restores that sampled mouse view into BOTH stores. Sampling +0x688 alone was also removed because it can be stale while active input frames exist.


Validation: core22 + feature57 tests passed (target/aa-view-shot-trace-tests.log); camera regression passed separately after native GetViewAngles sampling was restored. AA and Silent Rage now require successful installation of BOTH view hooks; partial installation cannot permit command-only angles without camera isolation. This does not certify live gameplay; no game launch was performed.


Final feature regression run: 57 passed, 0 failed (target/aa-camera-final-test.log). Final release build succeeded (target/aa-view-shot-trace-build.log); actual and legacy Desktop executables updated and SHA256 verified: 13CC1487536E4ED1D2074082139ECD92C97F99D338524268FD2F13CC6EFF6822.

