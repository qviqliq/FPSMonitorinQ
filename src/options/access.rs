//! Окно настроек для экранного диктора (UI Automation).
//!
//! Всё в окне нарисовано нами, и сама Windows видит там пустоту. Здесь ей рассказывают,
//! какие есть элементы, как называются, что с ними можно сделать и где сейчас фокус.
//! Вызовы приходят в поток окна: об этом просит `UseComThreading`.

// Так названы константы самой Windows.
#![allow(non_upper_case_globals)]

use windows::core::{implement, Error, IUnknown, Interface, Result, BSTR, VARIANT};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::SAFEARRAY;
use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayPutElement};
use windows::Win32::System::Variant::VT_I4;
use windows::Win32::UI::Accessibility::*;

use super::controls::{hit, layout, Control, Note, State};
use crate::paint::Rect;

/// Что диктор узнаёт у окна. `None` — окно закрыто или занято.
pub trait Page {
    fn state(&self, control: Control) -> Option<State>;
    fn name(&self, control: Control) -> Option<String>;
    fn note(&self, note: Note) -> Option<String>;
    /// Элемент в фокусе, если само окно сейчас активно.
    fn focused(&self) -> Option<Control>;
    fn focus(&self, control: Control);
    fn press(&self, control: Control);
    fn set_value(&self, control: Control, value: u32);
    /// Место элемента на экране: слева, сверху, ширина, высота.
    fn to_screen(&self, window: HWND, area: Rect) -> (f64, f64, f64, f64);
    fn from_screen(&self, window: HWND, x: f64, y: f64) -> (f32, f32);
}

type PageRef = &'static dyn Page;

/// О чём рассказать диктору.
#[derive(Clone, Copy)]
pub enum News {
    /// Фокус перешёл на другой элемент.
    Focus,
    /// У элемента в фокусе новое состояние.
    Changed,
    /// Новая строка о горячих клавишах: что нажать или почему нельзя.
    Keys,
    /// С обновлением что-то произошло.
    Updates,
}

/// Ответ на WM_GETOBJECT. `None` — спрашивают не нас, пусть отвечает Windows.
pub fn answer(page: PageRef, window: HWND, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    if lparam.0 as i32 != UiaRootObjectId {
        return None;
    }
    let root: IRawElementProviderSimple = Root { page, window }.into();
    Some(unsafe { UiaReturnRawElementProvider(window, wparam, lparam, &root) })
}

/// Окно закрывается: Windows отпускает всё, что о нём помнила.
pub fn forget(window: HWND) {
    unsafe { UiaReturnRawElementProvider(window, WPARAM(0), LPARAM(0), None) };
}

/// Вызывать, когда `App` никем не занят: диктор тут же спросит подробности.
pub fn tell(page: PageRef, window: HWND, news: News) {
    if !unsafe { UiaClientsAreListening() }.as_bool() {
        return;
    }
    let _ = match news {
        News::Focus => focused(page, window).and_then(|e| unsafe { UiaRaiseAutomationEvent(&simple(e)?, UIA_AutomationFocusChangedEventId) }),
        News::Changed => focused(page, window).and_then(changed),
        News::Keys => read_note(page, window, Note::Keys),
        News::Updates => read_note(page, window, Note::Updates),
    };
}

fn simple(element: Element) -> Result<IRawElementProviderSimple> {
    Ok(element.into())
}

fn changed(element: Element) -> Result<()> {
    let Node::Control(control) = element.node else { return Ok(()) };
    let state = element.page.state(control).ok_or_else(gone)?;
    let name = element.page.name(control).ok_or_else(gone)?;
    let provider = simple(element)?;
    let property = |id, old: VARIANT, new: VARIANT| unsafe { UiaRaiseAutomationPropertyChangedEvent(&provider, id, &old, &new) };
    match state {
        State::Check(on) => property(UIA_ToggleToggleStatePropertyId, toggle(!on).0.into(), toggle(on).0.into()),
        State::Choice(_) => unsafe { UiaRaiseAutomationEvent(&provider, UIA_SelectionItem_ElementSelectedEventId) },
        State::Range { value, .. } => property(UIA_RangeValueValuePropertyId, VARIANT::default(), (value as f64).into()),
        State::Button => property(UIA_NamePropertyId, VARIANT::default(), name.as_str().into()),
    }
}

fn read_note(page: PageRef, window: HWND, note: Note) -> Result<()> {
    let text = page.note(note).ok_or_else(gone)?;
    let root: IRawElementProviderSimple = Root { page, window }.into();
    unsafe {
        UiaRaiseNotificationEvent(
            &root,
            NotificationKind_Other,
            NotificationProcessing_ImportantMostRecent,
            &BSTR::from(text),
            &BSTR::from(if note == Note::Keys { "keys" } else { "updates" }),
        )
    }
}

/// Окно уже закрыто.
fn gone() -> Error {
    Error::from_hresult(windows::core::HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32))
}

/// «Такого нет» — для UI Automation это не ошибка, а пустой ответ.
fn nothing<T>() -> Result<T> {
    Err(Error::empty())
}

fn toggle(on: bool) -> ToggleState {
    if on { ToggleState_On } else { ToggleState_Off }
}

#[derive(Clone, Copy, PartialEq)]
enum Node {
    Control(Control),
    Note(Note),
}

fn nodes() -> Vec<(Node, Rect)> {
    let controls = layout().into_iter().map(|(c, area)| (Node::Control(c), area));
    controls.chain(Note::ALL.map(|note| (Node::Note(note), note.area()))).collect()
}

fn focused(page: PageRef, window: HWND) -> Result<Element> {
    let control = page.focused().ok_or_else(Error::empty)?;
    Ok(Element { page, window, node: Node::Control(control) })
}

#[implement(IRawElementProviderSimple, IRawElementProviderFragment, IRawElementProviderFragmentRoot)]
struct Root {
    page: PageRef,
    window: HWND,
}

impl Root_Impl {
    fn child(&self, node: Option<Node>) -> Result<IRawElementProviderFragment> {
        node.map_or_else(nothing, |node| Ok(Element { page: self.page, window: self.window, node }.into()))
    }
}

impl IRawElementProviderSimple_Impl for Root_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
    }

    fn GetPatternProvider(&self, _: UIA_PATTERN_ID) -> Result<IUnknown> {
        nothing()
    }

    /// Имя и вид окна Windows знает сама.
    fn GetPropertyValue(&self, _: UIA_PROPERTY_ID) -> Result<VARIANT> {
        Ok(VARIANT::default())
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        unsafe { UiaHostProviderFromHwnd(self.window) }
    }
}

impl IRawElementProviderFragment_Impl for Root_Impl {
    fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let nodes = nodes();
        self.child(match direction {
            NavigateDirection_FirstChild => nodes.first().map(|n| n.0),
            NavigateDirection_LastChild => nodes.last().map(|n| n.0),
            _ => None,
        })
    }

    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }

    fn BoundingRectangle(&self) -> Result<UiaRect> {
        Ok(UiaRect::default())
    }

    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }

    fn SetFocus(&self) -> Result<()> {
        Ok(())
    }

    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(Root { page: self.page, window: self.window }.into())
    }
}

impl IRawElementProviderFragmentRoot_Impl for Root_Impl {
    fn ElementProviderFromPoint(&self, x: f64, y: f64) -> Result<IRawElementProviderFragment> {
        let (x, y) = self.page.from_screen(self.window, x, y);
        let note = || Note::ALL.into_iter().find(|n| n.area().contains(x, y)).map(Node::Note);
        self.child(hit(x, y).map(Node::Control).or_else(note))
    }

    fn GetFocus(&self) -> Result<IRawElementProviderFragment> {
        focused(self.page, self.window).map(Into::into)
    }
}

#[implement(
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    IToggleProvider,
    ISelectionItemProvider,
    IRangeValueProvider,
    IInvokeProvider
)]
struct Element {
    page: PageRef,
    window: HWND,
    node: Node,
}

impl Element_Impl {
    fn state(&self) -> Result<State> {
        match self.node {
            Node::Control(control) => self.page.state(control).ok_or_else(gone),
            Node::Note(_) => nothing(),
        }
    }

    fn press(&self) -> Result<()> {
        if let Node::Control(control) = self.node {
            self.page.press(control);
        }
        Ok(())
    }

    fn range(&self) -> Result<(u32, u32, u32)> {
        match self.state()? {
            State::Range { value, min, max } => Ok((value, min, max)),
            _ => nothing(),
        }
    }

    fn index(&self) -> usize {
        nodes().iter().position(|(n, _)| *n == self.node).unwrap_or(0)
    }
}

impl IRawElementProviderSimple_Impl for Element_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
    }

    fn GetPatternProvider(&self, pattern: UIA_PATTERN_ID) -> Result<IUnknown> {
        use windows::core::IUnknownImpl;
        if matches!(self.node, Node::Note(_)) {
            return nothing();
        }
        match (self.state()?, pattern) {
            (State::Check(_), UIA_TogglePatternId) => self.to_interface::<IToggleProvider>().cast(),
            (State::Choice(_), UIA_SelectionItemPatternId) => self.to_interface::<ISelectionItemProvider>().cast(),
            (State::Range { .. }, UIA_RangeValuePatternId) => self.to_interface::<IRangeValueProvider>().cast(),
            (State::Button, UIA_InvokePatternId) => self.to_interface::<IInvokeProvider>().cast(),
            _ => nothing(),
        }
    }

    fn GetPropertyValue(&self, property: UIA_PROPERTY_ID) -> Result<VARIANT> {
        let control = match self.node {
            Node::Control(control) => Some(control),
            Node::Note(_) => None,
        };
        Ok(match property {
            UIA_NamePropertyId => match self.node {
                Node::Control(control) => self.page.name(control),
                Node::Note(note) => self.page.note(note),
            }
            .ok_or_else(gone)?
            .as_str()
            .into(),
            UIA_ControlTypePropertyId => match control.map(|_| self.state()).transpose()? {
                Some(State::Check(_)) => UIA_CheckBoxControlTypeId,
                Some(State::Choice(_)) => UIA_RadioButtonControlTypeId,
                Some(State::Range { .. }) => UIA_SliderControlTypeId,
                Some(State::Button) => UIA_ButtonControlTypeId,
                None => UIA_TextControlTypeId,
            }
            .0
            .into(),
            UIA_IsKeyboardFocusablePropertyId => control.is_some().into(),
            UIA_HasKeyboardFocusPropertyId => (control.is_some() && self.page.focused() == control).into(),
            UIA_IsEnabledPropertyId | UIA_IsControlElementPropertyId | UIA_IsContentElementPropertyId => true.into(),
            _ => VARIANT::default(),
        })
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        nothing()
    }
}

impl IRawElementProviderFragment_Impl for Element_Impl {
    fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let nodes = nodes();
        let next = match direction {
            NavigateDirection_Parent => return Ok(Root { page: self.page, window: self.window }.into()),
            NavigateDirection_NextSibling => nodes.get(self.index() + 1),
            NavigateDirection_PreviousSibling => self.index().checked_sub(1).and_then(|i| nodes.get(i)),
            _ => None,
        };
        next.map_or_else(nothing, |(node, _)| Ok(Element { page: self.page, window: self.window, node: *node }.into()))
    }

    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        unsafe {
            let id = SafeArrayCreateVector(VT_I4, 0, 2);
            for (i, part) in [UiaAppendRuntimeId as i32, self.index() as i32].iter().enumerate() {
                SafeArrayPutElement(id, &(i as i32), part as *const i32 as *const _)?;
            }
            Ok(id)
        }
    }

    fn BoundingRectangle(&self) -> Result<UiaRect> {
        let (left, top, width, height) = self.page.to_screen(self.window, nodes()[self.index()].1);
        Ok(UiaRect { left, top, width, height })
    }

    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }

    fn SetFocus(&self) -> Result<()> {
        if let Node::Control(control) = self.node {
            self.page.focus(control);
        }
        Ok(())
    }

    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(Root { page: self.page, window: self.window }.into())
    }
}

impl IToggleProvider_Impl for Element_Impl {
    fn Toggle(&self) -> Result<()> {
        self.press()
    }

    fn ToggleState(&self) -> Result<ToggleState> {
        Ok(toggle(self.state()? == State::Check(true)))
    }
}

impl ISelectionItemProvider_Impl for Element_Impl {
    fn Select(&self) -> Result<()> {
        self.press()
    }

    fn AddToSelection(&self) -> Result<()> {
        self.press()
    }

    /// Один вариант выбран всегда.
    fn RemoveFromSelection(&self) -> Result<()> {
        Err(E_INVALIDARG.into())
    }

    fn IsSelected(&self) -> Result<BOOL> {
        Ok((self.state()? == State::Choice(true)).into())
    }

    fn SelectionContainer(&self) -> Result<IRawElementProviderSimple> {
        nothing()
    }
}

impl IRangeValueProvider_Impl for Element_Impl {
    fn SetValue(&self, value: f64) -> Result<()> {
        if let Node::Control(control) = self.node {
            self.page.set_value(control, value as u32);
        }
        Ok(())
    }

    fn Value(&self) -> Result<f64> {
        Ok(self.range()?.0 as f64)
    }

    fn IsReadOnly(&self) -> Result<BOOL> {
        Ok(false.into())
    }

    fn Maximum(&self) -> Result<f64> {
        Ok(self.range()?.2 as f64)
    }

    fn Minimum(&self) -> Result<f64> {
        Ok(self.range()?.1 as f64)
    }

    fn LargeChange(&self) -> Result<f64> {
        Ok(20.0)
    }

    fn SmallChange(&self) -> Result<f64> {
        Ok(5.0)
    }
}

impl IInvokeProvider_Impl for Element_Impl {
    fn Invoke(&self) -> Result<()> {
        self.press()
    }
}
