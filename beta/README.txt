Leek / world material beta
Rust 2021, Windows x64, Source 2, рендер проекта DX11.

Назначение
Отдельный библиотечный crate с тремя world-материалами и изменением RGB.
По последнему запросу beta подключена к основному проекту через зависимость
yandere_feature -> yandere_world_beta. Адаптер src/feature/src/world/materials.rs
передаёт настройки и shutdown в beta; меню содержит три режима и выбор цвета. Собственного инжектора, DLL entry point и фонового потока нет.
Это подготовленный внутренний render-модуль под существующую архитектуру
проекта, а не внешняя программа, которая меняет шейдеры через чтение памяти.

Материалы
0 Flat: csgo_unlitgeneric, непрозрачный unlit, depth test on, fog off.
1 Plastic: csgo_complex, metalness=0.05, packed roughness B=128/255.
2 Metallic: csgo_complex, metalness=0.95, packed roughness B=25/255.
Для двух освещённых материалов roughness берётся из B-канала packed normal.
Значение normal RGB=128,128,128; отдельного несуществующего roughness scale нет.
F_PAINT_VERTEX_COLORS=0 не требует наличия vertex-paint атрибута у геометрии;
цвет поступает через примитив/instance tint. Оригинальный alpha сохраняется.
Чёрный metallic при отсутствии света/отражений может выглядеть тёмным:
результат зависит от освещения карты и её environment probes.

API и подключение
Config::default(): enabled=false, allow_writes=false, Flat, RGB=200,200,200.
update(Config) -> Result<(), UpdateError>: создать ресурсы, поставить два hook,
затем атомарно опубликовать enabled/mode/color одним значением.
Обязательны оба переключателя enabled и allow_writes. Выключенный update
не создаёт материалы и не устанавливает hooks; уже установленные hooks
пропускают вызов в оригинал. shutdown() восстанавливает слоты с проверкой.
sync_settings(&GameState) адаптирует существующие поля:
  misc.allow_writes
  visual.ambience.world_material
  visual.ambience.world_material_type
  visual.ambience.world_material_color
Четвёртый старый пункт Wireframe возвращает UnsupportedMode(3), а не Metallic.
diag_summary() показывает enabled, два hooks, готовность backend, mode,
RGBA, вызовы base/aggregate и число изменённых примитивов.

Условия вызова
update/sync_settings/shutdown являются unsafe API с требованиями в rustdoc.
Вызывать из уже инициализированного внутреннего host проекта на render/game
потоке, вне GeneratePrimitives. Текущий world/materials.rs является адаптером
к beta. Старый backend одновременно включать нельзя: те же слоты дадут SlotMismatch.
До выгрузки host нужно остановить update, вызвать shutdown и дождаться
отсутствия рендер-вызовов средствами host. Автоматическая выгрузка не включена.
Ресурсы материала и три имени сохраняются до завершения процесса: release ABI
сильных material handles пока не включён. KeyValues3 занимает 16 байт;
дерево и дочерние данные освобождаются проверенным tier0 destructor сразу
после синхронного CreateMaterial. Загрузка текста использует экспортированный
LoadKV3 с шестью аргументами, без промежуточного CUtlBuffer.
После ошибки parse/create
backend больше не пытается создавать ресурсы в этом процессе. Отсутствующие
стартовые DLL/экспорты/сигнатуры проверяются повторно с интервалом 1 секунда.
TICK_SLEEP_MS=4 задан для host; этот event-driven модуль сам не запускает tick.

Путь рендера
CBaseSceneObjectDesc::GeneratePrimitives и CAggregateSceneObjectDesc::GeneratePrimitives.
Исходный callback вызывается один раз, затем меняются только новые примитивы
с совпадающим scene_object. Обрабатываются fixed, overflow и duplicate buffers.
Base-примитивы с действительным entity owner исключены. Animated-персонажи,
оружие, небо и отдельный animated-prop hook не подключаются. Текстуры воды,
стекла и иных специальных поверхностей на этих world-путях тоже заменяются:
материалы beta непрозрачные; это общий стиль мира, а не сохранение их эффектов.
В hot path используются только живые engine-owned callback objects/output spans;
это unsafe native ABI, не универсальное чтение произвольных адресов.
VirtualQuery на каждый draw убран. Проверяются арифметика диапазонов,
отрицательные/чрезмерные счётчики, сброс output buffer и material-for-mode.
Лимит 4096 относится к одному append, а не к размеру всего frame output.
История исправления FPS и границы проверки: fps-investigation.txt.

Сборка и проверки из корня проекта
cargo test --manifest-path beta/Cargo.toml --offline
cargo clippy --manifest-path beta/Cargo.toml --offline --all-targets --no-deps -- -D warnings
cargo run --manifest-path beta/Cargo.toml --offline --example verify_build
cargo run --manifest-path beta/Cargo.toml --offline --example verify_native_kv3
cargo run --manifest-path beta/Cargo.toml --offline --example verify_assets
powershell -File beta/verify.ps1 -ViewerCli <полный_путь_к_Source2Viewer-CLI.exe>

verify_build читает DLL как PE-файлы и проверяет слоты и уникальность сигнатур.
Ничего не загружается в процесс игры. engine2 build глобал в файле равен -1:
номер заполняется при запуске. update проверяет runtime build == 14201.
verify_assets проверяет VPK references, декодирует поддерживаемые форматы;
неподдерживаемые форматы явно отмечает. verify.ps1 дополнительно использует
официальный Source 2 Viewer для KV3 parse и декодирования всех трёх текстур.
verify_native_kv3 загружает только tier0.dll штатным OS loader в свой отдельный
процесс, вызывает тот же constructor/LoadKV3/destructor, который использует
beta backend, и проверяет отклонение повреждённого текста. Игра не запускается,
другие процессы не открываются, их память не меняется. Этот executable
подтверждает нативный разбор KV3, но не компиляцию material shader рендерером.
Получить CLI: https://github.com/ValveResourceFormat/ValveResourceFormat/releases
Локальная проверка использовала CLI 21.2; утилита хранится только в beta/target.

Что проверено / что остаётся
См. verification.txt. Сборка, тесты, синтаксис KV3, нативный parse/destructor,
наличие и пиксели текстур, vtable targets и сигнатуры проверены вне игры.
Работа CreateMaterial и вид
всех трёх режимов в запущенной игре пока не проверены. Подключение в src
выполнено по последнему запросу; предыдущий verification.txt описывает состояние
до подключения. Для подтверждения вида нужен отдельный
запуск host на локальной карте: три режима, смена RGB, выключение, смена карты,
shutdown. Офлайн-проверки не подтверждают этот runtime результат.

Источники исследования
src/app/src/lib.rs; src/feature/src/world/{materials,scene}.rs;
src/core/src/utilities/{hooks,memory,modules,pattern}.rs;
src/config/src/{settings,signatures/patterns,signatures/offsets}.rs;
src/render/src/menu/core.rs; src/resources/src/{vpk,vtex}.rs;
docs/REFACTOR.md; Cargo.toml; .cargo/config.toml;
target/research/scene_material_ida.txt и локальные игровые DLL/VPK.
https://github.com/ValveResourceFormat/ValveResourceFormat/blob/master/Renderer/Shaders/csgo/csgo_complex.frag.slang
https://github.com/ValveResourceFormat/ValveResourceFormat/blob/master/Renderer/Shaders/csgo/csgo_complex.vert.slang
https://github.com/ValveResourceFormat/ValveResourceFormat/blob/master/Renderer/Shaders/csgo/csgo_unlitgeneric.frag.slang
https://github.com/ValveResourceFormat/ValveResourceFormat/blob/master/Renderer/Shaders/common/surface_generic_material.slang
https://s2v.app/ValveResourceFormat/guides/exporting-textures.html

Вывод исследования по текущему production-коду
Уточнение после проверки полных search paths: primary_white_color_tga_21186c76.vtex_c
и default_normal_tga_7652cb/default_normal_tga_b3f4ec4c находятся в core/pak01_dir.vpk.
Проверка только csgo/pak01_dir.vpk была неполной.
В локальном csgo/pak01_dir.vpk нет primary_white_color_tga_21186c76.vtex_c
и default_metalness_tga_bbc081da.vtex_c, используемых старыми definitions.
F_BLEND_MODE=1 в unlit означает translucent; в beta используется opaque=0.
Для csgo_complex при F_METALNESS_TEXTURE=0 действует g_flMetalness;
при opaque + texture=1 металл берётся из alpha color, а не автоматически
из указанной отдельной metalness-текстуры. Перенесённые из production ABI
и layout сохранены, а параметры сверены с локальным shader feature metadata.
