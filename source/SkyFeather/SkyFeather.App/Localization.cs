namespace SkyFeather;

internal static class Localization
{
    private static string _language = "EN";
    public static void SetLanguage(string? language) => _language = language is "UA" or "RU" ? language : "EN";

    public static string T(string key)
    {
        if (!Text.TryGetValue(key, out var values)) return key;
        return values.TryGetValue(_language, out var text) ? text : values["EN"];
    }

    private static readonly Dictionary<string, Dictionary<string, string>> Text = new()
    {
        ["PenDatabase"] = L("Feathers database", "База пер", "База перьев"),
        ["Sync"] = L("Sync with OTD…", "Синхронізувати з OTD…", "Синхронизировать с OTD…"),
        ["NotSynced"] = L("Not synchronized", "Не синхронізовано", "Не синхронизировано"),
        ["DetectedPens"] = L("Detected feathers", "Виявлені пера", "Обнаруженные перья"),
        ["Status"] = L("Status", "Стан", "Статус"),
        ["Refresh"] = L("Refresh", "Оновити", "Обновить"),
        ["Pressure"] = L("Pressure", "Тиск", "Давление"),
        ["PressureDescription"] = L("Curve: 0 — fast, 3 — linear, 6 — soft", "Крива: 0 — швидка, 3 — лінійна, 6 — м'яка", "Кривая: 0 — быстрая, 3 — линейная, 6 — мягкая"),
        ["SideButtons"] = L("Side buttons", "Бічні кнопки", "Боковые кнопки"),
        ["Startup"] = L("Tray Autostart", "Автозапуск у треї", "Автозапуск в трее"),
        ["DisabledState"] = L("Off", "Вимк.", "Выкл."), ["EnabledState"] = L("On", "Увімк.", "Вкл."),
        ["Searching"] = L("Searching for pen…", "Пошук пера…", "Поиск пера…"),
        ["RadialEditor"] = L("Radial Menu — click a sector to change its binding", "Радіальне меню — натисніть сектор, щоб змінити його", "Радиальное меню — нажмите сектор, чтобы изменить его"),
        ["Default"] = L("Default", "Типовий", "По умолчанию"), ["Custom"] = L("Custom", "Власний", "Пользовательский"),
        ["Save"] = L("Save", "Зберегти", "Сохранить"), ["Minimize"] = L("Minimize", "Згорнути", "Свернуть"),
        ["Lower"] = L("Lower", "Нижня", "Нижняя"), ["Upper"] = L("Upper", "Верхня", "Верхняя"),
        ["GraphWidth"] = L("width ↑", "ширина ↑", "ширина ↑"), ["GraphPressure"] = L("pressure →", "натиск →", "нажатие →"),
        ["GraphLinear"] = L("linear", "лінійна", "линейная"), ["GraphSelected"] = L("selected", "вибрана", "выбранная"),
        ["Binding"] = L("Binding", "Призначення", "Назначение"), ["Name"] = L("Name", "Назва", "Название"),
        ["Action"] = L("Action", "Дія", "Действие"), ["Parameter"] = L("Parameter", "Параметр", "Параметр"),
        ["Browse"] = L("Browse…", "Огляд…", "Обзор…"), ["Capture"] = L("Capture", "Записати", "Записать"),
        ["Programs"] = L("Programs", "Програми", "Программы"), ["AllFiles"] = L("All files", "Усі файли", "Все файлы"),
        ["Cancel"] = L("Cancel", "Скасувати", "Отмена"), ["Disabled"] = L("Disabled", "Вимкнено", "Отключено"),
        ["CloseMenu"] = L("Cancel: close the menu", "Скасувати: закрити меню", "Отмена: закрыть меню"),
        ["North"] = L("top", "угорі", "сверху"), ["NorthEast"] = L("top right", "угорі праворуч", "сверху справа"), ["East"] = L("right", "праворуч", "справа"), ["SouthEast"] = L("bottom right", "унизу праворуч", "снизу справа"),
        ["South"] = L("bottom", "унизу", "снизу"), ["SouthWest"] = L("bottom left", "унизу ліворуч", "снизу слева"), ["West"] = L("left", "ліворуч", "слева"), ["NorthWest"] = L("top left", "угорі ліворуч", "сверху слева"),
        ["RadialMenu"] = L("Radial Menu", "Радіальне меню", "Радиальное меню"),
        ["Keys"] = L("Keyboard shortcut", "Сполучення клавіш", "Сочетание клавиш"),
        ["Program"] = L("Program / screenshot", "Програма / знімок", "Программа / снимок"),
        ["RightClick"] = L("Right click", "Правий клік", "Правый щелчок"),
        ["KeyLabel"] = L("Keys", "Клавіші", "Клавиши"), ["ProgramLabel"] = L("Program", "Програма", "Программа"),
        ["ChordInvalid"] = L("Unknown or missing key. Use names like CTRL+Z or F5, joined with +.", "Невідома або пропущена клавіша. Пишіть, наприклад, CTRL+Z або F5 через +.", "Неизвестная или пропущенная клавиша. Пишите, например, CTRL+Z или F5 через +."),
        ["PressShortcut"] = L("Press a shortcut…", "Натисніть сполучення…", "Нажмите сочетание…"),
        ["LowerTarget"] = L("Lower side button", "Нижня бічна кнопка", "Нижняя боковая кнопка"),
        ["UpperTarget"] = L("Upper side button", "Верхня бічна кнопка", "Верхняя боковая кнопка"),
        ["Center"] = L("center", "центр", "центр"), ["PressureLive"] = L("Pressure", "Тиск", "Давление"),
        ["SettingsSaved"] = L("Settings saved: ", "Налаштування збережено: ", "Настройки сохранены: "),
        ["StartFailed"] = L("Sky Feather could not start: ", "Не вдалося запустити Sky Feather: ", "Не удалось запустить Sky Feather: "),
        ["NoSettingsFolder"] = L("the settings folder (%APPDATA%) is not available. Your settings were not changed.", "тека налаштувань (%APPDATA%) недоступна. Ваші налаштування не змінено.", "папка настроек (%APPDATA%) недоступна. Ваши настройки не изменены."),
        ["SettingsSaveFailed"] = L("Could not save settings: ", "Не вдалося зберегти налаштування: ", "Не удалось сохранить настройки: "),
        ["SettingsUnread"] = L("Could not read the settings, so the defaults are in use for now; at the first save your file is kept as {0}. Reason: {1}", "Не вдалося прочитати налаштування, тому поки діють стандартні; під час першого збереження ваш файл залишиться під назвою {0}. Причина: {1}", "Не удалось прочитать настройки, поэтому пока действуют стандартные; при первом сохранении ваш файл останется под именем {0}. Причина: {1}"),
        ["SettingsKept"] = L("your file is kept as {0}. Reason: {1}", "ваш файл залишився під назвою {0}. Причина: {1}", "ваш файл остался под именем {0}. Причина: {1}"),
        ["SettingsBad"] = L("The settings file is damaged, so the defaults are in use for now; at the first save your file is kept as {0}", "Файл налаштувань пошкоджено, тому поки діють стандартні; під час першого збереження ваш файл залишиться під назвою {0}", "Файл настроек повреждён, поэтому пока действуют стандартные; при первом сохранении ваш файл останется под именем {0}"),
        ["SettingsRing"] = L("The radial menu in the settings file does not have 8 sectors, so the default one is in use for now; at the first save your file is kept as {0}", "Radial Menu у файлі налаштувань має не 8 секторів, тому поки діє стандартне; під час першого збереження ваш файл залишиться під назвою {0}", "Radial Menu в файле настроек имеет не 8 секторов, поэтому пока действует стандартное; при первом сохранении ваш файл останется под именем {0}"),
        ["ProfileRefused"] = L("Your pen profile {0} is not used. Reason: {1}", "Ваш профіль пера {0} не використовується. Причина: {1}", "Ваш профиль пера {0} не используется. Причина: {1}"),
        ["MenuFailed"] = L("The radial menu cannot be drawn: ", "Не вдається намалювати Radial Menu: ", "Не удаётся нарисовать Radial Menu: "),
        ["AutostartFailed"] = L("Could not apply autostart: ", "Не вдалося застосувати автозапуск: ", "Не удалось применить автозапуск: "),
        ["ProgramMissing"] = L("No such file. Choose the program with Browse, without arguments, or leave the field empty for a screenshot.", "Такого файлу немає. Виберіть програму кнопкою «Огляд», без аргументів, або залиште поле порожнім для знімка екрана.", "Такого файла нет. Выберите программу кнопкой «Обзор», без аргументов, или оставьте поле пустым для снимка экрана."),
        ["BindingSaved"] = L("Binding saved", "Призначення збережено", "Назначение сохранено"),
        ["Edit"] = L("Edit: ", "Змінити: ", "Изменить: "), ["EditCenter"] = L("Edit center: ", "Змінити центр: ", "Изменить центр: "),
        ["NoPens"] = L("No recognized pens found", "Розпізнаних пер не знайдено", "Опознанных перьев не найдено"),
        ["Updated"] = L("Updated", "Оновлено", "Обновлено"), ["Devices"] = L("{0} devices", "пристроїв: {0}", "устройств: {0}")
        , ["SyncDownloading"] = L("Downloading the OpenTabletDriver pen database…", "Завантаження бази пер OpenTabletDriver…", "Загрузка базы перьев OpenTabletDriver…")
        , ["SyncParsing"] = L("Parsing configurations…", "Обробка конфігурацій…", "Разбор конфигураций…")
        , ["SyncProcessed"] = L("Devices processed: {0}…", "Оброблено пристроїв: {0}…", "Обработано устройств: {0}…")
        , ["SyncComplete"] = L("Pen database updated: {0} devices", "Базу пер оновлено, пристроїв: {0}", "База перьев обновлена, устройств: {0}")
        , ["SyncFailed"] = L("Synchronization failed: ", "Синхронізація не вдалася: ", "Синхронизация не удалась: ")
        , ["BuiltinProfile"] = L("built-in profile", "вбудований профіль", "встроенный профиль")
        , ["Descriptor"] = L("descriptor", "дескриптор", "дескриптор")
        , ["Unrecognized"] = L("unrecognized", "не розпізнано", "не распознано")
        , ["ButtonsUnsupported"] = L("side buttons not supported", "бічні кнопки не підтримуються", "боковые кнопки не поддерживаются")
        , ["TraySettings"] = L("Settings", "Налаштування", "Настройки"), ["TrayExit"] = L("Exit", "Вийти", "Выход")
        , ["ButtonsShort"] = L("btn.", "кн.", "кн.")
        , ["DbOfferTitle"] = L("Sky Feather — feathers database", "Sky Feather — база пер", "Sky Feather — база перьев")
        , ["DbOfferBody"] = L("Download the OpenTabletDriver pen database? It names more pens in the list of detected pens; side buttons work only with the pens Sky Feather has a built-in profile for. You can do this later from the Feathers database menu.", "Завантажити базу пер OpenTabletDriver? З нею у списку виявлених пер буде більше назв; бічні кнопки працюють лише з перами, для яких у Sky Feather є вбудований профіль. Пізніше це можна зробити через меню «База пер».", "Скачать базу перьев OpenTabletDriver? С ней в списке обнаруженных перьев будет больше названий; боковые кнопки работают только с перьями, для которых в Sky Feather есть встроенный профиль. Позже это можно сделать через меню «База перьев».")
        , ["ButtonsRawInput"] = L("Side buttons via Windows Raw Input", "Бічні кнопки через Windows Raw Input", "Боковые кнопки через Windows Raw Input")
        , ["ButtonsRegisterFailed"] = L("Raw Input registration failed", "Реєстрація Raw Input не вдалася", "Регистрация Raw Input не удалась")
        , ["UnknownStylus"] = L("Unknown stylus", "Невідомий стилус", "Неизвестный стилус")
        , ["PenNotFound"] = L("No pen found", "Перо не знайдено", "Перо не найдено")
        , ["Stylus"] = L("Stylus", "Стилус", "Стилус")
        , ["CheckUpdates"] = L("Check for updates", "Перевірити оновлення", "Проверить обновления")
        , ["UpdateChecking"] = L("Checking for updates…", "Перевірка оновлень…", "Проверка обновлений…")
        , ["UpdateUpToDate"] = L("You have the latest version: ", "Встановлено найновішу версію: ", "Установлена последняя версия: ")
        , ["UpdateAvailableTitle"] = L("Update available", "Доступне оновлення", "Доступно обновление")
        , ["UpdateAvailableBody"] = L(
            "Version {1} is available; you have {0}. Install it now? The application will restart.",
            "Доступна версія {1}, у вас {0}. Встановити зараз? Застосунок перезапуститься.",
            "Доступна версия {1}, у вас {0}. Установить сейчас? Приложение перезапустится.")
        , ["UpdateCloseEditor"] = L(
            "Version {0} is available. Close the binding window first, then check for updates again.",
            "Доступна версія {0}. Спершу закрийте вікно призначення, а потім знову перевірте оновлення.",
            "Доступна версия {0}. Сначала закройте окно назначения, а потом снова проверьте обновления.")
        , ["UpdateDownloading"] = L("Downloading update:", "Завантаження оновлення:", "Загрузка обновления:")
        , ["UpdatePostponed"] = L("Update postponed", "Оновлення відкладено", "Обновление отложено")
        , ["UpdateFailed"] = L("Update failed: ", "Оновлення не вдалося: ", "Обновление не удалось: ")
        , ["UpdateNotInstalled"] = L(
            "Updates are only available in an installed copy (this one runs from a build folder)",
            "Оновлення доступні лише у встановленій копії (ця запущена з теки збірки)",
            "Обновления доступны только в установленной копии (эта запущена из папки сборки)")
        , ["Restore"] = L("Restore", "Відновити розмір", "Восстановить размер")
        , ["Maximize"] = L("Maximize", "Розгорнути", "Развернуть")
        , ["Close"] = L("Close", "Закрити", "Закрыть")
        , ["Language"] = L("Language", "Мова", "Язык")
    };

    private static Dictionary<string, string> L(string en, string ua, string ru) => new() { ["EN"] = en, ["UA"] = ua, ["RU"] = ru };
}
