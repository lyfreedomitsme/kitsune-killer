# Kitsune Killer

Windows 10 и 11 x64. Kitsune VPN подключает к рабочей сети, а SSH-прокси направляет выбранные приложения и сайты через ваш сервер. Подключениями можно управлять независимо из одного окна и из области уведомлений.

**[Сборки для Windows](https://github.com/lyfreedomitsme/kitsune-killer/releases)** · [Инструкция](windows/KITSUNE.txt)

1. Скачайте **KitsuneKiller-Windows.zip** из Releases и распакуйте. Для обновления сначала выйдите из старой версии через меню значка у часов.
2. Запустите **KitsuneKiller.exe**. Приложение использует настройки прежней версии из `%APPDATA%\Proxy Tunnel`.
3. При первой настройке Kitsune выберите доверенный файл SSH с расширением `.conf`, установленный `kitsune.exe` и собственный рабочий профиль. Адрес сервера в профиле — `127.0.0.1:18443`.
4. Нажмите **Подключить Kitsune** и подтвердите запрос Windows.

В архиве есть окно приложения, служба подключений и инструкция. При распаковке оставьте оба файла `exe` в одной папке. Доступ к серверам и рабочий профиль выдаются отдельно. Не размещайте ключи, пароли и конфигурации в репозитории или Issues.

## Сборка

С установленными Rust и .NET 8 SDK выполните в корне проекта

```powershell
cargo build --locked --release --manifest-path desktop/Cargo.toml
dotnet publish windows/KitsuneKiller.csproj -c Release -r win-x64 --self-contained true -p:AssemblyName=KitsuneKiller.Engine -p:PublishSingleFile=true -p:IncludeNativeLibrariesForSelfExtract=true -p:EnableCompressionInSingleFile=true -o build/windows
Copy-Item desktop/target/release/kitsune-killer.exe build/windows/KitsuneKiller.exe
```

Запустите `build/windows/KitsuneKiller.exe`. Сам интерфейс работает на Rust и CPUI. Подключениями и системными настройками управляет `KitsuneKiller.Engine.exe`.

Основано на [Proxy Tunnel](https://github.com/cookiespooky/proxy-tunnel) и [proxy-tunnel-ai](https://github.com/lyfreedomitsme/proxy-tunnel-ai). В этой версии добавлено управление Kitsune для Windows.
