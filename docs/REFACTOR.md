# Yandere Rust — План рефакторинга под структуру `yandere-main`

Референс структуры: `C:\Users\dmitr\OneDrive\Desktop\yandere-main\src`.
Цель: сохранить быструю инкрементальную компиляцию Cargo workspace (`config`, `core`, `resources`, `render`, `feature`, `lua`, `app`, `loader`), но привести внутреннюю раскладку модулей к 1:1 соответствию с `yandere-main` — без монолитных файлов по 5000+ строк.

## Карта соответствия

| `yandere-main` (C++) | `yandere-rust` (целевая структура) | Статус |
| --- | --- | --- |
| `signatures/{game_addresses,patterns}` | `config/src/signatures/{mod,patterns,offsets,constants}.rs` | **Готово** |
| `changer/catalog/*` | `config/src/catalog/{mod,skin_catalog,collections,registry}.rs` | **Готово** |
| `core/settings.hpp` | `config/src/{settings,hotkeys,storage,ui_state}.rs` | **Готово** |
| `core/systems/impl/*` | `core/src/systems/{mod,bone,engine,entity,input,panorama,pawn,skin_status,state,tick,trace,usercmd,weapons}.rs` | **Готово** |
| `utilities/*` | `core/src/utilities/{mod,event_log,hooks,math,memory,modules,mutation,pattern,threading}.rs` | **Готово** |
| `core/features/world/impl/{scene,smoke,weather}` | `feature/src/world/{mod,scene,materials,weather}.rs` | **Готово** |
| `core/features/combat/impl/*` | `feature/src/combat/{mod,cmd,target,hitbox,multipoint,backtrack,extrapolation,hitchance,mindamage,hide_shots,silent}.rs` | **Готово** |
| `core/features/esp/{player,item,projectile,other}` | `feature/src/esp/{mod,player}.rs` | **Готово** |
| `core/features/changer/impl/{agents,econ_item_system,gloves,guns,knives}` | `feature/src/changer/{mod,econ}.rs` | **Готово** |
| `core/features/movement/impl/*` | `feature/src/movement/{mod,impls}.rs` | **Готово** |
| `core/features/misc/impl/*` | `feature/src/misc/{mod,c3,clantag,cvar,event_feed,visuals,votes}.rs` | **Готово** |
| `core/rendering/impl/{menu,widgets,context,native_inspect}` | `render/src/{menu/core.rs,backend/*,widgets/*,inspect/*}` | **Готово** (остаётся внутреннее дробление `menu/core.rs` по вкладкам) |

## Правила рефакторинга
- Каждый этап — чисто структурный перенос + re-export публичных символов, чтобы `app/src/lib.rs` и тесты не ломались.
- После каждого этапа обязательны `cargo check --workspace` и `cargo test` затронутых крейтов.
- Никаких выдуманных оффсетов/сигнатур при переносе.
