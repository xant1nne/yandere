# Lua API yandere

Срез исходников 02.12.2026: `src/lua/src/bindings.rs`, `api.rs`.
Этот список описывает реально зарегистрированные привязки, а не пожелания.

| Пространство | Доступно |
|---|---|
| `Vector(x,y,z)` | поля x/y/z; Length, Length2D, Dot, Cross, Normalize; +, -, умножение на число/вектор, унарный минус |
| `Vector2D(x,y)` | поля x/y; Length, Dot, Normalize, + |
| `QAngle(p,y,r)` | поля p/y/r |
| `Color(r,g,b,a)` | поля r/g/b/a; a по умолчанию 255 |
| `bit` | bor, band, bxor, bnot, lshift, rshift, rol, ror, tobit, tohex |
| `table` | стандартные функции; дополнительно new, clear |
| `json` | encode, decode |
| `msgpack` | pack, unpack; псевдонимы encode, decode |
| `time` | GetEpochMilliseconds, GetUnixTime, GetLocalTime (h,m,s,ms), Schedule(delaySeconds, callback, ...args) |
| `log` | Print, Console, Event; глобальный print пишет в лог |
| `defer(callback, ...args)` | обработчик завершения скрипта |
| `database` | чтение/запись по ключу, nil удаляет ключ, pairs; JSON на диске |
| `events.<name>` | Set(fn), Unset(fn), Fire(...); вызов events.name(fn, enabled) регистрирует/снимает обработчик |

События можно создавать самостоятельно. Хост сейчас вызывает только `render` и `shutdown`.
Каталог автоматических событий содержит только `render` и `shutdown`.
`input_poll`, `pre_movement`, `post_movement`, `createmove`, `player_sound`
можно использовать как пользовательские имена и отправлять через `events.Fire`;
автоматических игровых emitters у них нет.
`render` обрабатывается Lua worker: доступа к DrawList он не даёт.

Нет привязок entities, memory, settings, renderer, UI, UserCmd и movement recorder.
Возвращаемые математическими операциями таблицы не всегда имеют метатаблицу исходного типа;
цепочки вызовов методов не гарантируются.

Стандартные string/math/table доступны. io/os/debug/package/require/ffi, загрузка кода,
coroutine, pcall/xpcall удалены; JIT выключен. Лимиты состояния: 32 MiB,
1 млн инструкций и 25 мс на выполнение. Это бюджет скриптов, не гарантия real-time.
