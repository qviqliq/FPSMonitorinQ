//! Запуск вместе с Windows.
//!
//! Программе нужны права администратора, а обычная автозагрузка таких не пускает.
//! Планировщик заданий пускает, причём без вопроса при каждом входе. То же задание
//! создаёт установщик, см. `AddAutostart` в installer.iss.

use windows::core::{Result, BSTR, VARIANT};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::TaskScheduler::*;

const NAME: &str = "FPSMonitorinQ";

/// Запускается ли вместе с Windows именно эта копия программы.
pub fn enabled() -> bool {
    let on = || -> Result<bool> {
        unsafe {
            let task = folder()?.GetTask(&BSTR::from(NAME))?;
            let xml = task.Xml()?.to_string().to_lowercase();
            Ok(task.Enabled()?.as_bool() && xml.contains(&command().to_lowercase()))
        }
    };
    on().unwrap_or(false)
}

/// Без прав администратора Windows откажет.
pub fn set(on: bool) -> Result<()> {
    unsafe {
        let folder = folder()?;
        let name = BSTR::from(NAME);
        if !on {
            // Чужую копию выключать незачем: в окне и так было «выключено».
            return folder.DeleteTask(&name, 0);
        }
        let user = |key| std::env::var(key).unwrap_or_default();
        let xml = task_xml(&format!("{}\\{}", user("USERDOMAIN"), user("USERNAME")));
        let none = VARIANT::default();
        folder.RegisterTask(&name, &BSTR::from(xml), TASK_CREATE_OR_UPDATE.0, &none, &none, TASK_LOGON_INTERACTIVE_TOKEN, &none)?;
        Ok(())
    }
}

fn folder() -> Result<ITaskFolder> {
    unsafe {
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let none = VARIANT::default();
        service.Connect(&none, &none, &none, &none)?;
        service.GetFolder(&BSTR::from("\\"))
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn command() -> String {
    let exe = std::env::current_exe().unwrap_or_default();
    format!("<Command>{}</Command>", escape(&exe.to_string_lossy()))
}

fn task_xml(user: &str) -> String {
    let (user, command) = (escape(user), command());
    // Настройки по умолчанию не пускают на батарее и закрывают через три дня.
    format!(
        r#"<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
<Triggers><LogonTrigger><UserId>{user}</UserId></LogonTrigger></Triggers>
<Principals><Principal id="Author"><UserId>{user}</UserId>
<LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
<Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
<ExecutionTimeLimit>PT0S</ExecutionTimeLimit><Priority>5</Priority></Settings>
<Actions Context="Author"><Exec>{command}</Exec></Actions></Task>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strange_names_do_not_break_the_task() {
        let xml = task_xml(r"PC\Tom & <Jerry>");
        assert_eq!(xml.matches(r"<UserId>PC\Tom &amp; &lt;Jerry&gt;</UserId>").count(), 2);
        assert!(xml.contains(&command()));
    }
}