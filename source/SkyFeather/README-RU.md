# Исходники Sky Feather

Основное WPF-приложение находится в `SkyFeather.App`. Оно читает перо через
Windows Raw Input (коллекция Digitizer/Pen), разбирая отчёты по профилю
конкретной модели, и не обращается к службе Wacom. Профили лежат JSON-файлами в
папке `Profiles` рядом с exe и подхватываются на лету — поддержка нового пера
добавляется новым файлом, без пересборки.

Сборка выполняется локальным .NET SDK из `source\tools\dotnet-sdk`:

```powershell
dotnet publish .\SkyFeather.App\SkyFeather.App.csproj -c Release -r win-x64 --self-contained true -p:PublishSingleFile=true -p:IncludeNativeLibrariesForSelfExtract=true -o ..\..\outputs\sky-feather
```

Вспомогательные проекты (в сборку приложения не входят): `SkyFeather.Probe` и
`SkyFeather.ButtonProbe` — диагностические HID-пробники. `SkyFeather.SelfTest` —
автономные проверки, не требующие железа: значения по умолчанию в конфигурации и
контракт профилей пера из `Profiles/*.json` (маски статуса не пересекаются,
диапазоны положительны и т. п.). Запускается вручную из своей папки:

```powershell
dotnet run -c Release
```

Код возврата 0 означает, что все проверки прошли.

Миграция не полагается на номера `oemNN.inf`: `Migrate-From-Wacom.ps1` находит все
установленные пакеты с издателем Wacom и удаляет их. `Restore-Wacom.ps1`
устанавливает обратно все INF из `source\vendor\wacom-drivers-all`.
