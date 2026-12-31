# Kitsune Killer

Клиент для Kitsune VPN и SSH-прокси на Rust. Подключения можно включать независимо. Через SSH можно направлять трафик выбранных сайтов и инструментов разработки.

## Скачать

| Система | Архив | Настройка |
| --- | --- | --- |
| Windows 10 и 11 · x64 · 1.6.5 | [Скачать для Windows](https://github.com/lyfreedomitsme/kitsune-killer/releases/download/v1.6.7/KitsuneKiller-Windows.zip) | [Инструкция для Windows](windows/KITSUNE.txt) |
| macOS 13 и новее · Apple Silicon (M-серия, arm64) · 1.6.7 | [Скачать для Mac](https://github.com/lyfreedomitsme/kitsune-killer/releases/download/v1.6.7/KitsuneKiller-macOS-Apple-Silicon.zip) | [Инструкция для macOS](macos/README.md) |

[Релиз и контрольные суммы SHA-256](https://github.com/lyfreedomitsme/kitsune-killer/releases/tag/v1.6.7) · [Все версии](https://github.com/lyfreedomitsme/kitsune-killer/releases)

## macOS

В версии 1.6.7 красная кнопка скрывает окно и оставляет VPN и прокси включёнными. В разделе **Сайты и CLI** можно включать отдельные сервисы, добавлять свои домены и выбирать команды Терминала. YouTube включён по умолчанию.

1. Распакуйте ZIP и переместите **Kitsune Killer.app** в «Программы». Сборка для Mac с процессором Apple. Intel не поддерживается.
2. Запустите приложение. Сборка подписана локально без нотариального заверения Apple, поэтому macOS может показать предупреждение. Проверьте источник архива и контрольную сумму перед запуском.
3. Для SSH-прокси выберите «Настроить прокси». Можно перенести настройки с Windows или подключиться к серверу по SSH. Для VPN выберите SSH-конфигурацию и профиль Kitsune. Компонент Privacy 1.3.2 входит в архив Mac.

[Настройка прокси для RSCode](macos/router/README.md) доступна отдельно. В этом режиме возможен прямой выход в интернет при недоступности прокси.

## Windows

1. Скачайте **KitsuneKiller-Windows.zip** и распакуйте. Перед обновлением выйдите из старой версии через значок у часов.
2. Запустите **KitsuneKiller.exe**. Приложение использует настройки, ключи и журнал прежней версии из `%APPDATA%\Proxy Tunnel`.
3. Для Kitsune в разделе **Настройки** выберите конфигурацию SSH, установленный `kitsune.exe` и выданный рабочий профиль. Адрес сервера в профиле должен быть `127.0.0.1:18443`.
4. Нажмите **Подключить VPN** и подтвердите запрос Windows.

Rust-приложение управляет SSH-прокси, локальным PAC, настройками Windows и треем. Для рабочего VPN оно запускает системный клиент OpenSSH и установленный клиент Kitsune. Подключение к серверу SSH-прокси реализовано через Russh.

В настройках SSH-прокси в блоке **Автозапуск** можно включить запуск клиента при входе в Windows и отдельно включить подключение SSH-прокси при каждом запуске клиента. Рабочий VPN включается вручную.

## Сборка из исходников

[Сборка приложения для macOS](macos/README.md#сборка) · [Архитектура клиента для Windows](desktop/README.md)

В Windows с установленными Rust и средствами сборки Visual Studio выполните в корне проекта

```powershell
cargo test --locked --release --manifest-path desktop/Cargo.toml
cargo build --locked --release --manifest-path desktop/Cargo.toml
```

Запустите `desktop/target/release/kitsune-killer.exe`. В архив Windows входят один исполняемый файл и инструкция.

Основано на [Proxy Tunnel](https://github.com/cookiespooky/proxy-tunnel) и [proxy-tunnel-ai](https://github.com/lyfreedomitsme/proxy-tunnel-ai).
