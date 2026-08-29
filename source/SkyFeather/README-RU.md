# Исходники SkyFeather

Основное WPF-приложение находится в `SkyFeather.App`. Оно напрямую читает HID-коллекции Lenovo WACF2200 и не обращается к службе Wacom.

Сборка выполняется локальным .NET SDK из `source\tools\dotnet-sdk`:

```powershell
dotnet publish .\SkyFeather.App\SkyFeather.App.csproj -c Release -r win-x64 --self-contained true -p:PublishSingleFile=true -p:IncludeNativeLibrariesForSelfExtract=true -o ..\..\outputs\SkyFeather
```

`SkyFeather.Probe` содержит диагностический HID-пробник. `SkyFeather.SelfTest` содержит автономную проверку преобразования давления и Synthetic Pen API.

Миграция не полагается на номера `oemNN.inf`: `Migrate-From-Wacom.ps1` находит все установленные пакеты с издателем Wacom и удаляет их. `Restore-Wacom.ps1` устанавливает обратно все INF из `source\vendor\wacom-drivers-all`.
