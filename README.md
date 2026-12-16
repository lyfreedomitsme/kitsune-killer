# Kitsune Killer

Windows 10 и 11 x64. Одно приложение на Rust для рабочего Kitsune VPN и SSH-прокси. В интерфейсе CPUI можно отдельно управлять подключениями, настроить маршрутизацию и посмотреть журнал.

**[Сборки Windows](https://github.com/lyfreedomitsme/kitsune-killer/releases)** · [Инструкция](windows/KITSUNE.txt)

1. Скачайте **KitsuneKiller-Windows.zip** и распакуйте. Перед обновлением выйдите из старой версии через значок у часов.
2. Запустите **KitsuneKiller.exe**. Приложение использует настройки, ключи и журнал прежней версии из `%APPDATA%\Proxy Tunnel`.
3. Для Kitsune в разделе **Настройки** выберите конфигурацию SSH, установленный `kitsune.exe` и выданный рабочий профиль. Адрес сервера в профиле должен быть `127.0.0.1:18443`.
4. Нажмите **Подключить VPN** и подтвердите запрос Windows.

Rust-приложение управляет SSH-прокси, локальным PAC, настройками Windows и треем. Для рабочего VPN оно запускает системный клиент OpenSSH и установленный клиент Kitsune. Подключение к серверу SSH-прокси реализовано через Russh.

В настройках SSH-прокси в блоке **Автозапуск** можно включить запуск клиента при входе в Windows и отдельно включить подключение SSH-прокси при каждом запуске клиента. Рабочий VPN включается вручную.

## Сборка

В Windows с установленными Rust и средствами сборки Visual Studio выполните в корне проекта

```powershell
cargo test --locked --release --manifest-path desktop/Cargo.toml
cargo build --locked --release --manifest-path desktop/Cargo.toml
```

Запустите `desktop/target/release/kitsune-killer.exe`. В архив Windows входят один исполняемый файл и инструкция.

Основано на [Proxy Tunnel](https://github.com/cookiespooky/proxy-tunnel) и [proxy-tunnel-ai](https://github.com/lyfreedomitsme/proxy-tunnel-ai).
