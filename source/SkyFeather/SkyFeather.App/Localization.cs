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
        , ["DbOfferTitle"] = L("Sky Feather — feathers database", "Sky Feather — база пер", "Sky Feather — база перьев")
        , ["DbOfferBody"] = L("Download the OpenTabletDriver pen database? It adds support for other styluses and is updated rarely. You can do this later from the Pen database menu.", "Завантажити базу пер OpenTabletDriver? Вона додає підтримку інших стилусів і оновлюється рідко. Пізніше це можна зробити через меню «База пер».", "Скачать базу перьев OpenTabletDriver? Она добавляет поддержку других стилусов и обновляется редко. Позже это можно сделать через меню «База перьев».")
        , ["ButtonsRawInput"] = L("Side buttons via Windows Raw Input", "Бічні кнопки через Windows Raw Input", "Боковые кнопки через Windows Raw Input")
        , ["ButtonsRegisterFailed"] = L("Raw Input registration failed", "Реєстрація Raw Input не вдалася", "Регистрация Raw Input не удалась")
        , ["UnknownStylus"] = L("Unknown stylus", "Невідомий стилус", "Неизвестный стилус")
        , ["PenNotFound"] = L("No pen found", "Перо не знайдено", "Перо не найдено")
        , ["Stylus"] = L("Stylus", "Стилус", "Стилус")
        , ["HidHideNeededTitle"] = L("Custom pressure needs HidHide", "Custom-тиск потребує HidHide", "Custom-давление требует HidHide")
        , ["HidHideNeededBody"] = L(
            "Custom pressure works by hiding the native pen (the HidHide driver) so that only one pen — with your curve — reaches applications. HidHide is not installed. Download and install it now? Windows will ask for administrator confirmation.",
            "Custom-тиск працює так: нативне перо ховається (драйвер HidHide), щоб до застосунків доходило лише одне перо — з вашою кривою. HidHide не встановлено. Завантажити та встановити зараз? Windows попросить підтвердження адміністратора.",
            "Custom-давление работает так: нативное перо прячется (драйвер HidHide), чтобы до приложений доходило только одно перо — с вашей кривой. HidHide не установлен. Скачать и установить сейчас? Windows попросит подтверждение администратора.")
        , ["HidHideDownloading"] = L("Downloading HidHide…", "Завантаження HidHide…", "Загрузка HidHide…")
        , ["HidHideInstalling"] = L("Installing HidHide (confirm the Windows prompt)…", "Встановлення HidHide (підтвердіть запит Windows)…", "Установка HidHide (подтвердите запрос Windows)…")
        , ["HidHideInstalled"] = L(
            "HidHide installed. A reboot may be needed for the transform to take effect — if Custom does not engage, restart the PC and try again.",
            "HidHide встановлено. Щоб трансформація запрацювала, може знадобитися перезавантаження — якщо Custom не вмикається, перезавантажте ПК і спробуйте ще раз.",
            "HidHide установлен. Чтобы трансформация заработала, может понадобиться перезагрузка — если Custom не включается, перезагрузите ПК и попробуйте снова.")
        , ["HidHideMissing"] = L("HidHide unavailable — staying on Default", "HidHide недоступний — залишаюсь на Default", "HidHide недоступен — остаюсь на Default")
    };

    private static Dictionary<string, string> L(string en, string ua, string ru) => new() { ["EN"] = en, ["UA"] = ua, ["RU"] = ru };
}
