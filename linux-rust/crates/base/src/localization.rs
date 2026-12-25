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
    ("PressureWriteFailed", ["Pressure curve not applied: ", "Криву тиску не застосовано: ", "Кривую давления не удалось применить: "]),
    ("SideButtons", ["Side buttons", "Бічні кнопки", "Боковые кнопки"]),
    ("Startup", ["Tray Autostart", "Автозапуск у треї", "Автозапуск в трее"]),
    ("DisabledState", ["Off", "Вимк.", "Выкл."]),
    ("EnabledState", ["On", "Увімк.", "Вкл."]),
    ("RadialEditor", ["Radial Menu — click a sector to change its binding", "Радіальне меню — натисніть сектор, щоб змінити його", "Радиальное меню — нажмите сектор, чтобы изменить его"]),
    ("Default", ["Default", "Типовий", "По умолчанию"]),
    ("Custom", ["Custom", "Власний", "Пользовательский"]),
    ("Save", ["Save", "Зберегти", "Сохранить"]),
    ("Minimize", ["Minimize", "Згорнути", "Свернуть"]),
    ("Settings", ["Settings", "Налаштування", "Настройки"]),
    ("Language", ["Language", "Мова", "Язык"]),
    ("SystemTitleBar", ["System title bar", "Системний заголовок вікна", "Системный заголовок окна"]),
    ("Lower", ["Lower", "Нижня", "Нижняя"]),
    ("Upper", ["Upper", "Верхня", "Верхняя"]),
    ("Tap", ["SHORT", "КОРОТКО", "КОРОТКО"]),
    ("Hold", ["LONG", "ДОВГО", "ДОЛГО"]),
    ("Searching", ["Searching for pen…", "Пошук пера…", "Поиск пера…"]),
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
    ("CloseMenu", ["Cancel: close the menu", "Скасувати: закрити меню", "Отмена: закрыть меню"]),
    ("Keys", ["Keyboard shortcut", "Сполучення клавіш", "Сочетание клавиш"]),
    ("Program", ["Program / screenshot", "Програма / знімок", "Программа / снимок"]),
    ("RightClick", ["Right click", "Правий клік", "Правый щелчок"]),
    ("KeyLabel", ["Keys", "Клавіші", "Клавиши"]),
    ("ProgramLabel", ["Program", "Програма", "Программа"]),
    ("PressShortcut", ["Press a shortcut…", "Натисніть сполучення…", "Нажмите сочетание…"]),
    ("LowerTarget", ["Lower side button", "Нижня бічна кнопка", "Нижняя боковая кнопка"]),
    ("UpperTarget", ["Upper side button", "Верхня бічна кнопка", "Верхняя боковая кнопка"]),
    ("LowerHoldTarget", ["Lower side button — hold", "Нижня бічна кнопка — утримання", "Нижняя боковая кнопка — удержание"]),
    ("UpperHoldTarget", ["Upper side button — hold", "Верхня бічна кнопка — утримання", "Верхняя боковая кнопка — удержание"]),
    ("HoldHint", ["Keys stay pressed while the button is held. Mouse buttons: LMB, RMB, MMB (e.g. ALT+RMB).", "Клавіші натиснуті, поки кнопку утримують. Кнопки миші: LMB, RMB, MMB (напр. ALT+RMB).", "Клавиши нажаты, пока кнопку удерживают. Кнопки мыши: LMB, RMB, MMB (напр. ALT+RMB)."]),
    ("Center", ["center", "центр", "центр"]),
    // The keys of the eight sectors are the position names of the settings file: the caller hands such a name
    // to `t`, which returns one it does not know as it is.
    ("North", ["top", "угорі", "сверху"]),
    ("NorthEast", ["top right", "угорі праворуч", "сверху справа"]),
    ("East", ["right", "праворуч", "справа"]),
    ("SouthEast", ["bottom right", "унизу праворуч", "снизу справа"]),
    ("South", ["bottom", "унизу", "снизу"]),
    ("SouthWest", ["bottom left", "унизу ліворуч", "снизу слева"]),
    ("West", ["left", "ліворуч", "слева"]),
    ("NorthWest", ["top left", "угорі ліворуч", "сверху слева"]),
    ("PressureLive", ["Pressure", "Тиск", "Давление"]),
    ("SettingsSaved", ["Settings saved: ", "Налаштування збережено: ", "Настройки сохранены: "]),
    ("BindingSaved", ["Binding saved", "Призначення збережено", "Назначение сохранено"]),
    ("Edit", ["Edit: ", "Змінити: ", "Изменить: "]),
    ("EditCenter", ["Edit center: ", "Змінити центр: ", "Изменить центр: "]),
    ("NoPens", ["No recognized pens found", "Розпізнаних пер не знайдено", "Опознанных перьев не найдено"]),
    ("Updated", ["Updated", "Оновлено", "Обновлено"]),
    ("Devices", ["{0} devices", "пристроїв: {0}", "устройств: {0}"]),
    ("SyncDownloading", ["Downloading the OpenTabletDriver pen database…", "Завантаження бази пер OpenTabletDriver…", "Загрузка базы перьев OpenTabletDriver…"]),
    ("SyncParsing", ["Parsing configurations…", "Обробка конфігурацій…", "Разбор конфигураций…"]),
    ("SyncProcessed", ["Devices processed: {0}…", "Оброблено пристроїв: {0}…", "Обработано устройств: {0}…"]),
    ("SyncComplete", ["Pen database updated: {0} devices", "Базу пер оновлено, пристроїв: {0}", "База перьев обновлена, устройств: {0}"]),
    ("SyncFailed", ["Synchronization failed: ", "Синхронізація не вдалася: ", "Синхронизация не удалась: "]),
    ("BuiltinProfile", ["built-in profile", "вбудований профіль", "встроенный профиль"]),
    ("Descriptor", ["descriptor", "дескриптор", "дескриптор"]),
    ("Unrecognized", ["unrecognized", "не розпізнано", "не распознано"]),
    ("ButtonsUnsupported", ["side buttons not supported", "бічні кнопки не підтримуються", "боковые кнопки не поддерживаются"]),
    ("ButtonsShort", ["btn.", "кн.", "кн."]),
    ("DbOfferTitle", ["Sky Feather — feathers database", "Sky Feather — база пер", "Sky Feather — база перьев"]),
    ("DbOfferBody", ["Download the OpenTabletDriver pen database? It names more pens in the list of detected pens; side buttons work only with the pens Sky Feather has a built-in profile for. You can do this later from the Feathers database menu.", "Завантажити базу пер OpenTabletDriver? З нею у списку виявлених пер буде більше назв; бічні кнопки працюють лише з перами, для яких у Sky Feather є вбудований профіль. Пізніше це можна зробити через меню «База пер».", "Скачать базу перьев OpenTabletDriver? С ней в списке обнаруженных перьев будет больше названий; боковые кнопки работают только с перьями, для которых в Sky Feather есть встроенный профиль. Позже это можно сделать через меню «База перьев»."]),
    ("ButtonsRawInput", ["Side buttons via Linux hidraw", "Бічні кнопки через Linux hidraw", "Боковые кнопки через Linux hidraw"]),
    ("ButtonsRegisterFailed", ["hidraw registration failed", "Реєстрація hidraw не вдалася", "Регистрация hidraw не удалась"]),
    ("StartFailed", ["Sky Feather could not start: {0}.\nThe log has the details.", "Sky Feather не вдалося запустити: {0}.\nПодробиці в журналі.", "Sky Feather не удалось запустить: {0}.\nПодробности в журнале."]),
    ("ExitApp", ["Exit", "Вийти", "Выход"]),
    ("ProgramMissing", ["No such file. Give one full path without arguments, or nothing for a screenshot.", "Такого файлу немає. Потрібен повний шлях без аргументів; порожнє поле — знімок екрана.", "Такого файла нет. Нужен полный путь без аргументов; пустое поле — снимок экрана."]),
    ("ChordInvalid", ["Unknown or missing key. Use names like CTRL+Z, ALT+RMB or F5, joined with +.", "Невідома або пропущена клавіша. Пишіть, наприклад, CTRL+Z, ALT+RMB або F5 через +.", "Неизвестная или пропущенная клавиша. Пишите, например, CTRL+Z, ALT+RMB или F5 через +."]),
    ("RadialMenu", ["Radial Menu", "Радіальне меню", "Радиальное меню"]),
    ("SettingsSaveFailed", ["Could not save settings: ", "Не вдалося зберегти налаштування: ", "Не удалось сохранить настройки: "]),
    ("AutostartFailed", ["Could not apply autostart: ", "Не вдалося застосувати автозапуск: ", "Не удалось применить автозапуск: "]),
    ("CaptureAbortHint", ["Press Esc to cancel capture", "Натисніть Esc, щоб скасувати запис", "Нажмите Esc, чтобы отменить запись"]),
    ("CaptureUnsupported", ["This key cannot be used in a shortcut", "Цю клавішу не можна використати у сполученні", "Эту клавишу нельзя использовать в сочетании"]),
    ("UpdateEndedFailed", ["The update failed; the log has the details.", "Оновлення не вдалося; подробиці в журналі.", "Обновление не удалось; подробности в журнале."]),
    ("UpdateEndedRunning", ["The update ended and this copy kept running; the log has the details.", "Оновлення завершилося, а ця копія продовжує працювати; подробиці в журналі.", "Обновление завершилось, а эта копия продолжает работать; подробности в журнале."]),
    ("UpdateUntracked", ["The update was started, but its outcome will not be reported: ", "Оновлення запущено, але про його результат не буде повідомлено: ", "Обновление запущено, но о его результате не будет сообщено: "]),
    // Lasting problems (health.rs), shown next to the status message.
    ("HealthRadialMenu", ["Radial menu unavailable", "Радіальне меню недоступне", "Радиальное меню недоступно"]),
    ("HealthVirtualInput", ["Cannot send keys: /dev/uinput is not writable", "Не можу надсилати клавіші: /dev/uinput недоступний", "Не могу отправлять клавиши: /dev/uinput недоступен"]),
    ("HealthPenReader", ["Pen is not read", "Перо не читається", "Перо не читается"]),
    ("HealthCompositorBinding", ["Pen-to-screen binding unavailable", "Прив'язка пера до екрана недоступна", "Привязка пера к экрану недоступна"]),
    ("HealthOutsideClick", ["Click outside does not close the menu: no access to mouse/touchpad", "Клік поза меню не закриває його: немає доступу до миші/тачпада", "Клик мимо меню не закрывает его: нет доступа к мыши/тачпаду"]),
    ("HealthConfig", ["Settings file unreadable, defaults in use; old file kept as", "Файл налаштувань не читається, діють типові; старий збережено як", "Файл настроек не читается, действуют стандартные; старый сохранён как"]),
    ("HealthConfigUnread", ["Could not read the settings, so the defaults are in use for now; at the first save your file is kept as", "Не вдалося прочитати налаштування, тому поки діють типові; під час першого збереження ваш файл залишиться під назвою", "Не удалось прочитать настройки, поэтому пока действуют стандартные; при первом сохранении ваш файл останется под именем"]),
    ("HealthConfigBad", ["The settings file is damaged, so the defaults are in use for now; at the first save your file is kept as", "Файл налаштувань пошкоджено, тому поки діють типові; під час першого збереження ваш файл залишиться під назвою", "Файл настроек повреждён, поэтому пока действуют стандартные; при первом сохранении ваш файл останется под именем"]),
    ("HealthConfigRing", ["The radial menu in the settings file does not have 8 sectors, so the default one is in use for now; at the first save your file is kept as", "Радіальне меню у файлі налаштувань має не 8 секторів, тому поки діє типове; під час першого збереження ваш файл залишиться під назвою", "Радиальное меню в файле настроек имеет не 8 секторов, поэтому пока действует стандартное; при первом сохранении ваш файл останется под именем"]),
    ("HealthConfigSave", ["Settings could not be saved at start", "Не вдалося зберегти налаштування під час запуску", "Не удалось сохранить настройки при запуске"]),
    ("HealthUdevRules", ["Access rules needed, run", "Потрібні правила доступу, виконайте", "Нужны правила доступа, выполните"]),
    ("HealthUdevApply", ["Access rules not in force yet, run", "Правила доступу ще не діють, виконайте", "Правила доступа ещё не действуют, выполните"]),
    ("HealthUdevPen", ["The access rules do not cover this pen: add the line in parentheses to /etc/udev/rules.d/70-sky-feather-own.rules, then run sudo udevadm control --reload && sudo udevadm trigger", "Правила доступу не охоплюють це перо: додайте рядок у дужках до /etc/udev/rules.d/70-sky-feather-own.rules і виконайте sudo udevadm control --reload && sudo udevadm trigger", "Правила доступа не охватывают это перо: добавьте строку в скобках в /etc/udev/rules.d/70-sky-feather-own.rules и выполните sudo udevadm control --reload && sudo udevadm trigger"]),
    ("HealthBindingWatch", ["A new pen screen setting applies only when the pen comes near or on Refresh", "Нове налаштування екрана пера діє лише з наближенням пера або після «Оновити»", "Новая настройка экрана пера действует только при поднесении пера или после «Обновить»"]),
    ("HealthActionThread", ["A button action did not start: the system refused a new thread", "Дію кнопки не запущено: система не дала створити потік", "Действие кнопки не запущено: система не дала создать поток"]),
    ("HealthResumeWatch", ["Wake from sleep is not noticed; if a pen button misbehaves after it, restart the program", "Пробудження зі сну не помічається; якщо після нього кнопка пера збоїть, перезапустіть програму", "Пробуждение из сна не замечается; если после него кнопка пера сбоит, перезапустите программу"]),
    ("UnknownStylus", ["Unknown stylus", "Невідомий стилус", "Неизвестный стилус"]),
    ("PenNotFound", ["No pen found", "Перо не знайдено", "Перо не найдено"]),
    ("Stylus", ["Stylus", "Стилус", "Стилус"]),
    ("CheckUpdates", ["Check for updates", "Перевірити оновлення", "Проверить обновления"]),
    ("UpdateChecking", ["Checking for updates…", "Перевірка оновлень…", "Проверка обновлений…"]),
    ("UpdateUpToDate", ["You have the latest version: ", "Встановлено найновішу версію: ", "Установлена последняя версия: "]),
    ("UpdateAvailableTitle", ["Update available", "Доступне оновлення", "Доступно обновление"]),
    ("UpdateAvailableBody", ["Version {1} is available; you have {0}. Install it now? The application will restart, and if the new version fails to start it is rolled back automatically.", "Доступна версія {1}, у вас {0}. Встановити зараз? Застосунок перезапуститься, а якщо нова версія не запуститься — відкат виконається автоматично.", "Доступна версия {1}, у вас {0}. Установить сейчас? Приложение перезапустится, а если новая версия не запустится — откат произойдёт автоматически."]),
    ("UpdateAvailableFailedBody", ["Version {1} did not start last time and was rolled back; you have {0}. Try it again? The application will restart, and if the new version fails to start it is rolled back automatically.", "Версія {1} минулого разу не запустилася, і її відкотили; у вас {0}. Спробувати ще раз? Застосунок перезапуститься, а якщо нова версія не запуститься — відкат виконається автоматично.", "Версия {1} в прошлый раз не запустилась и была откачена; у вас {0}. Попробовать ещё раз? Приложение перезапустится, а если новая версия не запустится — откат произойдёт автоматически."]),
    ("UpdateNoBuild", ["Version {0} has no build for this computer", "Для цього комп’ютера немає збірки {0}", "Для этого компьютера нет сборки {0}"]),
    ("UpdateNoLinuxRelease", ["No Linux update has been published yet", "Оновлення для Linux ще не опубліковано", "Обновление для Linux ещё не опубликовано"]),
    ("UpdateStarting", ["Updating to {0}: the window will close and open again", "Оновлення до {0}: вікно закриється й відкриється знову", "Обновление до {0}: окно закроется и откроется снова"]),
    ("UpdateBackStarting", ["Going back to {0}: the window will close and open again", "Повернення до {0}: вікно закриється й відкриється знову", "Возврат к {0}: окно закроется и откроется снова"]),
    ("UpdateDone", ["Updated to version {0}", "Оновлено до версії {0}", "Обновлено до версии {0}"]),
    ("UpdateBackDone", ["Back on version {0}", "Повернуто версію {0}", "Возвращена версия {0}"]),
    ("UpdateCameBack", ["The new version did not start; version {0} is back", "Нова версія не запустилась; повернуто {0}", "Новая версия не запустилась; возвращена {0}"]),
    ("UpdateBackButton", ["Previous version", "Попередня версія", "Предыдущая версия"]),
    ("UpdateBackTitle", ["Previous version", "Попередня версія", "Предыдущая версия"]),
    ("UpdateBackBody", ["Go back to version {0}? The window will close and open again.", "Повернути версію {0}? Вікно закриється й відкриється знову.", "Вернуться к версии {0}? Окно закроется и откроется снова."]),
    ("UpdateFailed", ["Update failed: ", "Оновлення не вдалося: ", "Обновление не удалось: "]),
    ("UpdateNotInstalled", ["This copy is not installed, so it does not update itself. Install it from its folder: ./sky-feather install .", "Цю копію не встановлено, тому вона не оновлюється сама. Встановіть її з її теки: ./sky-feather install .", "Эта копия не установлена, поэтому сама не обновляется. Установите её из её папки: ./sky-feather install ."]),
    ("UpdateAhead", ["{0}-dev is newer than release {1}", "{0}-dev новіша за реліз {1}", "{0}-dev новее релиза {1}"]),
    ("Restore", ["Restore", "Відновити розмір", "Восстановить размер"]),
    ("Maximize", ["Maximize", "Розгорнути", "Развернуть"]),
    ("Close", ["Close", "Закрити", "Закрыть"]),

];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_is_unique_and_its_three_texts_take_the_same_values() {
        let mut keys = std::collections::HashSet::new();
        for (key, texts) in TEXT {
            assert!(keys.insert(key), "'{key}' is twice in the table");
            let [en, ua, ru] = texts.map(|text| ["{0}", "{1}"].map(|place| text.contains(place)));
            assert_eq!((ua, ru), (en, en), "placeholders of '{key}'");
        }
    }
}
