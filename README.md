# Proxy Tunnel · Kitsune

Windows 10 и 11 x64. Одно окно для рабочего VPN Kitsune и SSH-прокси. Оба подключения можно включать отдельно.

**[Скачать для Windows](https://github.com/lyfreedomitsme/kitsune-killer/releases/latest/download/ProxyTunnel-Windows.zip)** · [Все версии](https://github.com/lyfreedomitsme/kitsune-killer/releases) · [Инструкция](windows/KITSUNE.txt)

1. Скачайте **ProxyTunnel-Windows.zip** из Releases и распакуйте. Для обновления сначала выйдите из старой версии через меню значка у часов.
2. Запустите **ProxyTunnel.exe**. Настройки прежней версии сохраняются.
3. При первой настройке Kitsune выберите доверенный файл SSH с расширением `.conf`, установленный `kitsune.exe` и собственный рабочий профиль. Адрес сервера в профиле — `127.0.0.1:18443`.
4. Нажмите **Подключить Kitsune** и подтвердите запрос Windows.

В архиве только приложение и инструкция. Доступ к серверам и рабочий профиль выдаются отдельно. Не размещайте ключи, пароли и конфигурации в репозитории или Issues.

## Сборка

С установленным .NET 8 SDK выполните в корне проекта

```powershell
dotnet publish windows/ProxyTunnel.csproj -c Release -r win-x64 --self-contained true -p:PublishSingleFile=true -p:IncludeNativeLibrariesForSelfExtract=true -p:EnableCompressionInSingleFile=true -o out
```

Основано на [Proxy Tunnel](https://github.com/cookiespooky/proxy-tunnel) и [proxy-tunnel-ai](https://github.com/lyfreedomitsme/proxy-tunnel-ai). В этой версии добавлено управление Kitsune для Windows.
