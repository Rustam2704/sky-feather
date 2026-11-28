//! Translation of `Localization.cs`. The table is the original's, key for key.

use std::sync::atomic::{AtomicUsize, Ordering};

/// Index into each table row: 0 = EN, 1 = UA, 2 = RU.
static LANGUAGE: AtomicUsize = AtomicUsize::new(0);

pub fn set_language(language: &str) {
    let index = match language { "UA" => 1, "RU" => 2, _ => 0 };
    LANGUAGE.store(index, Ordering::Relaxed);
}

/// The text for `key` in the current language; an unknown key is returned as is.
pub fn t(key: &str) -> String {
    match TEXT.iter().find(|(name, _)| *name == key) {
        Some((_, values)) => values[LANGUAGE.load(Ordering::Relaxed)].to_string(),
        None => key.to_string(),
    }
}

static TEXT: &[(&str, [&str; 3])] = &[
    // The Yes / No of the original's MessageBox, which Windows words itself.
    ("Yes", ["Yes", "Так", "Да"]),
    ("No", ["No", "Ні", "Нет"]),
    ("PenDatabase", ["Feathers database", "База пер", "База перьев"]),
    ("Sync", ["Sync with OTD…", "Синхронізувати з OTD…", "Синхронизировать с OTD…"]),
    ("NotSynced", ["Not synchronized", "Не синхронізовано", "Не синхронизировано"]),
    ("DetectedPens", ["Detected feathers", "Виявлені пера", "Обнаруженные перья"]),
    ("Status", ["Status", "Стан", "Статус"]),
    ("Refresh", ["Refresh", "Оновити", "Обновить"]),
    ("Pressure", ["Pressure", "Тиск", "Давление"]),
    ("PressureDescription", ["Curve: 0 — fast, 3 — linear, 6 — soft", "Крива: 0 — швидка, 3 — лінійна, 6 — м'яка", "Кривая: 0 — быстрая, 3 — линейная, 6 — мягкая"]),
    ("SideButtons", ["Side buttons", "Бічні кнопки", "Боковые кнопки"]),
    ("Startup", ["Tray Autostart", "Автозапуск у треї", "Автозапуск в трее"]),
    ("DisabledState", ["Off", "Off", "Off"]),
    ("EnabledState", ["On", "On", "On"]),
    ("RadialEditor", ["Radial Menu — click a sector to change its binding", "Radial Menu — натисніть сектор, щоб змінити призначення", "Radial Menu — нажмите сектор, чтобы изменить назначение"]),
    ("Default", ["Default", "Типовий", "По умолчанию"]),
    ("Custom", ["Custom", "Власний", "Пользовательский"]),
    ("Save", ["Save", "Зберегти", "Сохранить"]),
    ("Minimize", ["Minimize", "Згорнути", "Свернуть"]),
    ("Lower", ["Lower", "Нижня", "Нижняя"]),
    ("Upper", ["Upper", "Верхня", "Верхняя"]),
    ("GraphWidth", ["width ↑", "ширина ↑", "ширина ↑"]),
    ("GraphPressure", ["pressure →", "натиск →", "нажатие →"]),
    ("GraphLinear", ["linear", "лінійна", "линейная"]),
    ("GraphSelected", ["selected", "вибрана", "выбранная"]),
    ("Binding", ["Binding", "Призначення", "Назначение"]),
    ("Name", ["Name", "Назва", "Название"]),
    ("Action", ["Action", "Дія", "Действие"]),
    ("Parameter", ["Parameter", "Параметр", "Параметр"]),
    ("Browse", ["Browse…", "Огляд…", "Обзор…"]),
    ("Capture", ["Capture", "Записати", "Записать"]),
    ("Cancel", ["Cancel", "Скасувати", "Отмена"]),
    ("Disabled", ["Disabled", "Вимкнено", "Отключено"]),
    ("Keys", ["Keyboard shortcut", "Сполучення клавіш", "Сочетание клавиш"]),
    ("Program", ["Program / screenshot", "Програма / знімок екрана", "Программа / снимок экрана"]),
    ("RightClick", ["Right mouse button", "Права кнопка миші", "Правая кнопка мыши"]),
    ("KeyLabel", ["Keys", "Клавіші", "Клавиши"]),
    ("ProgramLabel", ["Program", "Програма", "Программа"]),
    ("PressShortcut", ["Press a shortcut…", "Натисніть сполучення…", "Нажмите сочетание…"]),
    ("LowerTarget", ["Lower side button", "Нижня бічна кнопка", "Нижняя боковая кнопка"]),
    ("UpperTarget", ["Upper side button", "Верхня бічна кнопка", "Верхняя боковая кнопка"]),
    ("Center", ["center", "центр", "центр"]),
    ("PressureLive", ["Pressure", "Тиск", "Давление"]),
    ("SettingsSaved", ["Settings saved: ", "Налаштування збережено: ", "Настройки сохранены: "]),
    ("BindingSaved", ["Binding saved", "Призначення збережено", "Назначение сохранено"]),
    ("Edit", ["Edit: ", "Змінити: ", "Изменить: "]),
    ("EditCenter", ["Edit center: ", "Змінити центр: ", "Изменить центр: "]),
    ("NoPens", ["No recognized pens found", "Розпізнаних пер не знайдено", "Опознанных перьев не найдено"]),
    ("Updated", ["Updated", "Оновлено", "Обновлено"]),
    ("Devices", ["devices", "пристроїв", "устройств"]),
    ("SyncDownloading", ["Downloading the OpenTabletDriver pen database…", "Завантаження бази пер OpenTabletDriver…", "Загрузка базы перьев OpenTabletDriver…"]),
    ("SyncParsing", ["Parsing configurations…", "Обробка конфігурацій…", "Разбор конфигураций…"]),
    ("SyncProcessed", ["Devices processed: {0}…", "Оброблено пристроїв: {0}…", "Обработано устройств: {0}…"]),
    ("SyncComplete", ["Pen database updated: {0} devices", "Базу пер оновлено: {0} пристроїв", "База перьев обновлена: {0} устройств"]),
    ("SyncFailed", ["Synchronization failed: ", "Синхронізація не вдалася: ", "Синхронизация не удалась: "]),
    ("BuiltinProfile", ["built-in profile", "вбудований профіль", "встроенный профиль"]),
    ("Descriptor", ["descriptor", "дескриптор", "дескриптор"]),
    ("Unrecognized", ["unrecognized", "не розпізнано", "не распознано"]),
    ("ButtonsShort", ["btn.", "кн.", "кн."]),
    ("DbOfferTitle", ["Sky Feather — feathers database", "Sky Feather — база пер", "Sky Feather — база перьев"]),
    ("DbOfferBody", ["Download the OpenTabletDriver pen database? It adds support for other styluses and is updated rarely. You can do this later from the Pen database menu.", "Завантажити базу пер OpenTabletDriver? Вона додає підтримку інших стилусів і оновлюється рідко. Пізніше це можна зробити через меню «База пер».", "Скачать базу перьев OpenTabletDriver? Она добавляет поддержку других стилусов и обновляется редко. Позже это можно сделать через меню «База перьев»."]),
    ("ButtonsRawInput", ["Side buttons via Linux hidraw", "Бічні кнопки через Linux hidraw", "Боковые кнопки через Linux hidraw"]),
    ("ButtonsRegisterFailed", ["hidraw registration failed", "Реєстрація hidraw не вдалася", "Регистрация hidraw не удалась"]),
    ("UnknownStylus", ["Unknown stylus", "Невідомий стилус", "Неизвестный стилус"]),
    ("PenNotFound", ["No pen found", "Перо не знайдено", "Перо не найдено"]),
    ("Stylus", ["Stylus", "Стилус", "Стилус"]),
    ("CheckUpdates", ["Check for updates", "Перевірити оновлення", "Проверить обновления"]),
    ("UpdateChecking", ["Checking for updates…", "Перевірка оновлень…", "Проверка обновлений…"]),
    ("UpdateUpToDate", ["You have the latest version: ", "Встановлено найновішу версію: ", "Установлена последняя версия: "]),
    ("UpdateAvailableTitle", ["Update available", "Доступне оновлення", "Доступно обновление"]),
    ("UpdateAvailableBody", ["Version {1} is available; you have {0}. Install it now? The application will restart, and if the new version fails to start it is rolled back automatically.", "Доступна версія {1}, у вас {0}. Встановити зараз? Застосунок перезапуститься, а якщо нова версія не запуститься — відкат виконається автоматично.", "Доступна версия {1}, у вас {0}. Установить сейчас? Приложение перезапустится, а если новая версия не запустится — откат произойдёт автоматически."]),
    ("UpdateDownloading", ["Downloading update:", "Завантаження оновлення:", "Загрузка обновления:"]),
    ("UpdatePostponed", ["Update postponed", "Оновлення відкладено", "Обновление отложено"]),
    ("UpdateFailed", ["Update failed: ", "Оновлення не вдалося: ", "Обновление не удалось: "]),
    ("UpdateNotInstalled", ["Updates are only available in an installed copy (this one runs from a build folder)", "Оновлення доступні лише у встановленій копії (ця запущена з теки збірки)", "Обновления доступны только в установленной копии (эта запущена из папки сборки)"]),
    ("Maximize", ["Maximize", "Розгорнути", "Развернуть"]),
    ("Close", ["Close", "Закрити", "Закрыть"]),

];
