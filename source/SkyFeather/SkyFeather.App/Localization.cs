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
        ["Subtitle"] = L("Independent Lenovo WACF2200 controller — no Wacom runtime", "Незалежний контролер Lenovo WACF2200 — без Wacom runtime", "Независимый контроллер Lenovo WACF2200 — без Wacom runtime"),
        ["DetectedPens"] = L("Detected feathers", "Виявлені пера", "Обнаруженные перья"),
        ["Status"] = L("Status", "Стан", "Статус"),
        ["Refresh"] = L("Refresh", "Оновити", "Обновить"),
        ["Pressure"] = L("Pressure", "Тиск", "Давление"),
        ["PressureDescription"] = L("Curve: 0 — fast, 3 — linear, 6 — soft", "Крива: 0 — швидка, 3 — лінійна, 6 — м'яка", "Кривая: 0 — быстрая, 3 — линейная, 6 — мягкая"),
        ["SideButtons"] = L("Side buttons", "Бічні кнопки", "Боковые кнопки"),
        ["Startup"] = L("Tray Autostart", "Автозапуск у треї", "Автозапуск в трее"),
        ["DisabledState"] = L("Off", "Off", "Off"), ["EnabledState"] = L("On", "On", "On"),
        ["RadialEditor"] = L("Radial Menu — click a sector to change its binding", "Radial Menu — натисніть сектор, щоб змінити призначення", "Radial Menu — нажмите сектор, чтобы изменить назначение"),
        ["Default"] = L("Default", "Типовий", "По умолчанию"), ["Custom"] = L("Custom", "Власний", "Пользовательский"),
        ["Save"] = L("Save", "Зберегти", "Сохранить"), ["Minimize"] = L("Minimize", "Згорнути", "Свернуть"),
        ["Lower"] = L("Lower", "Нижня", "Нижняя"), ["Upper"] = L("Upper", "Верхня", "Верхняя"),
        ["GraphWidth"] = L("width ↑", "ширина ↑", "ширина ↑"), ["GraphPressure"] = L("pressure →", "натиск →", "нажатие →"),
        ["GraphLinear"] = L("linear", "лінійна", "линейная"), ["GraphSelected"] = L("selected", "вибрана", "выбранная"),
        ["Binding"] = L("Binding", "Призначення", "Назначение"), ["Name"] = L("Name", "Назва", "Название"),
        ["Action"] = L("Action", "Дія", "Действие"), ["Parameter"] = L("Parameter", "Параметр", "Параметр"),
        ["Browse"] = L("Browse…", "Огляд…", "Обзор…"), ["Capture"] = L("Capture", "Записати", "Записать"),
        ["Cancel"] = L("Cancel", "Скасувати", "Отмена"), ["Disabled"] = L("Disabled", "Вимкнено", "Отключено"),
        ["Keys"] = L("Keyboard shortcut", "Сполучення клавіш", "Сочетание клавиш"),
        ["Program"] = L("Program / screenshot", "Програма / знімок екрана", "Программа / снимок экрана"),
        ["RightClick"] = L("Right mouse button", "Права кнопка миші", "Правая кнопка мыши"),
        ["KeyLabel"] = L("Keys", "Клавіші", "Клавиши"), ["ProgramLabel"] = L("Program", "Програма", "Программа"),
        ["PressShortcut"] = L("Press a shortcut…", "Натисніть сполучення…", "Нажмите сочетание…"),
        ["LowerTarget"] = L("Lower side button", "Нижня бічна кнопка", "Нижняя боковая кнопка"),
        ["UpperTarget"] = L("Upper side button", "Верхня бічна кнопка", "Верхняя боковая кнопка"),
        ["Center"] = L("center", "центр", "центр"), ["PressureLive"] = L("Pressure", "Тиск", "Давление"),
        ["SettingsSaved"] = L("Settings saved: ", "Налаштування збережено: ", "Настройки сохранены: "),
        ["BindingSaved"] = L("Binding saved", "Призначення збережено", "Назначение сохранено"),
        ["Edit"] = L("Edit: ", "Змінити: ", "Изменить: "), ["EditCenter"] = L("Edit center: ", "Змінити центр: ", "Изменить центр: "),
        ["NoPens"] = L("No recognized pens found", "Розпізнаних пер не знайдено", "Опознанных перьев не найдено"),
        ["Updated"] = L("Updated", "Оновлено", "Обновлено"), ["Devices"] = L("devices", "пристроїв", "устройств")
        , ["SyncDownloading"] = L("Downloading the OpenTabletDriver pen database…", "Завантаження бази пер OpenTabletDriver…", "Загрузка базы перьев OpenTabletDriver…")
        , ["SyncParsing"] = L("Parsing configurations…", "Обробка конфігурацій…", "Разбор конфигураций…")
        , ["SyncProcessed"] = L("Devices processed: {0}…", "Оброблено пристроїв: {0}…", "Обработано устройств: {0}…")
        , ["SyncComplete"] = L("Pen database updated: {0} devices", "Базу пер оновлено: {0} пристроїв", "База перьев обновлена: {0} устройств")
        , ["SyncFailed"] = L("Synchronization failed: ", "Синхронізація не вдалася: ", "Синхронизация не удалась: ")
        , ["BuiltinProfile"] = L("built-in profile", "вбудований профіль", "встроенный профиль")
        , ["Descriptor"] = L("descriptor", "дескриптор", "дескриптор")
        , ["Unrecognized"] = L("unrecognized", "не розпізнано", "не распознано")
        , ["ButtonsShort"] = L("btn.", "кн.", "кн.")
        , ["AutoStartEnabled"] = L("Autostart enabled", "Автозапуск увімкнено", "Автозапуск включён")
        , ["AutoStartDisabled"] = L("Autostart disabled", "Автозапуск вимкнено", "Автозапуск выключен")
        , ["DbOfferTitle"] = L("Sky Feather — feathers database", "Sky Feather — база пер", "Sky Feather — база перьев")
        , ["DbOfferBody"] = L("Download the OpenTabletDriver pen database? It adds support for other styluses and is updated rarely. You can do this later from the Pen database menu.", "Завантажити базу пер OpenTabletDriver? Вона додає підтримку інших стилусів і оновлюється рідко. Пізніше це можна зробити через меню «База пер».", "Скачать базу перьев OpenTabletDriver? Она добавляет поддержку других стилусов и обновляется редко. Позже это можно сделать через меню «База перьев».")
        , ["PenConnected"] = L("Pen connected", "Перо підключено", "Перо подключено")
        , ["PenReconnecting"] = L("Pen error; retrying", "Помилка пера; повтор", "Ошибка пера; повтор")
        , ["ButtonsConnected"] = L("Side buttons connected", "Бічні кнопки підключено", "Боковые кнопки подключены")
        , ["ButtonsRawInput"] = L("Side buttons via Windows Raw Input", "Бічні кнопки через Windows Raw Input", "Боковые кнопки через Windows Raw Input")
        , ["ButtonsRegisterFailed"] = L("Raw Input registration failed", "Реєстрація Raw Input не вдалася", "Регистрация Raw Input не удалась")
        , ["UnknownStylus"] = L("Unknown stylus", "Невідомий стилус", "Неизвестный стилус")
        , ["PenNotFound"] = L("No pen found", "Перо не знайдено", "Перо не найдено")
        , ["Stylus"] = L("Stylus", "Стилус", "Стилус")
    };

    private static Dictionary<string, string> L(string en, string ua, string ru) => new() { ["EN"] = en, ["UA"] = ua, ["RU"] = ru };
}
