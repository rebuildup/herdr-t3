//! CPUI implementations of the product components the shared story
//! manifests reference (issue #913). Each entry maps the same
//! `path#Export` ref the Web runner resolves in `src/` to the CPUI port;
//! `a11y_role` is the primary AccessKit role the component emits, used
//! by fault injection (`drop-first-role-node`).

use cpui::Ui;
use serde_json::Value;

use crate::manifest::Node;
use crate::mount::MountCx;

pub type ComponentFn = fn(&mut Ui<'_>, &Value, &[Node], &mut MountCx);

pub struct ComponentDef {
    pub render: ComponentFn,
    pub a11y_role: Option<&'static str>,
    /// Whether the component paints an icon/glyph asset (Asset axis).
    pub has_icon: bool,
}

/// Look up the CPUI port for a manifest component ref
/// (`src/path.tsx#Export`). Returns `None` for refs with no port yet —
/// the mount renders a visible marker so missing ports fail loudly.
pub fn lookup(component_ref: &str) -> Option<ComponentDef> {
    let (path, name) = component_ref.split_once('#')?;
    let def = match (path, name) {
        ("src/components/ui/button.tsx", "Button") => ComponentDef {
            render: button::render,
            a11y_role: Some("button"),
            has_icon: false,
        },
        ("src/components/ui/alert.tsx", "Alert") => ComponentDef {
            render: alert::render_alert,
            a11y_role: Some("alert"),
            has_icon: false,
        },
        ("src/components/ui/alert.tsx", "AlertTitle")
        | ("src/components/ui/alert.tsx", "AlertDescription")
        | ("src/components/ui/alert.tsx", "AlertAction") => ComponentDef {
            render: alert::render_slot,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/input.tsx", "Input") => ComponentDef {
            render: input::render,
            a11y_role: Some("textbox"),
            has_icon: false,
        },
        ("src/components/ui/spinner.tsx", "Spinner") => ComponentDef {
            render: spinner::render,
            a11y_role: Some("status"),
            has_icon: true,
        },
        ("src/components/surfaceLayout.tsx", "SurfaceLoadingRows") => ComponentDef {
            render: surface::render_loading_rows,
            a11y_role: Some("status"),
            has_icon: false,
        },
        ("src/components/surfaceLayout.tsx", "SurfaceSkeletonRows") => ComponentDef {
            render: surface::render_skeleton_rows,
            a11y_role: Some("status"),
            has_icon: false,
        },
        ("src/components/ui/badge.tsx", "Badge") => ComponentDef {
            render: badge::render,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/status-badge.tsx", "StatusBadge") => ComponentDef {
            render: badge::render_status,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/kbd.tsx", "Kbd") => ComponentDef {
            render: kbd::render,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/kbd.tsx", "KbdGroup") => ComponentDef {
            render: kbd::render_group,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/separator.tsx", "Separator") => ComponentDef {
            render: separator::render,
            a11y_role: Some("separator"),
            has_icon: false,
        },
        ("src/components/ui/skeleton.tsx", "Skeleton") => ComponentDef {
            render: skeleton::render,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/switch.tsx", "Switch") => ComponentDef {
            render: switch::render,
            a11y_role: Some("switch"),
            has_icon: false,
        },
        ("src/components/ui/toggle.tsx", "Toggle") => ComponentDef {
            render: toggle::render_toggle,
            a11y_role: Some("button"),
            has_icon: false,
        },
        ("src/components/ui/toggle-group.tsx", "ToggleGroup") => ComponentDef {
            render: toggle::render_group,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/toggle-group.tsx", "ToggleGroupItem")
        | ("src/components/ui/toggle-group.tsx", "Toggle") => ComponentDef {
            render: toggle::render_toggle,
            a11y_role: Some("button"),
            has_icon: false,
        },
        // issue #931 — overlay/form primitives.
        ("src/components/ui/dialog.tsx", "Dialog")
        | ("src/components/ui/dialog.tsx", "DialogPortal")
        | ("src/components/ui/dialog.tsx", "DialogViewport")
        | ("src/components/ui/dialog.tsx", "DialogTrigger")
        | ("src/components/ui/dialog.tsx", "DialogClose") => ComponentDef {
            render: dialog::render_passthrough,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/dialog.tsx", "DialogPopup")
        | ("src/components/ui/dialog.tsx", "DialogContent") => ComponentDef {
            render: dialog::render_popup,
            a11y_role: Some("dialog"),
            has_icon: true, // close glyph
        },
        ("src/components/ui/dialog.tsx", "DialogHeader") => ComponentDef {
            render: dialog::render_header,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/dialog.tsx", "DialogFooter") => ComponentDef {
            render: dialog::render_footer,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/dialog.tsx", "DialogTitle") => ComponentDef {
            render: dialog::render_title,
            a11y_role: Some("heading"),
            has_icon: false,
        },
        ("src/components/ui/dialog.tsx", "DialogDescription") => ComponentDef {
            render: dialog::render_description,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/dialog.tsx", "DialogPanel") => ComponentDef {
            render: dialog::render_panel,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/dialog.tsx", "DialogAction") => ComponentDef {
            render: dialog::render_action,
            a11y_role: Some("button"),
            has_icon: false,
        },
        ("src/components/ui/popover.tsx", "Popover")
        | ("src/components/ui/popover.tsx", "PopoverTrigger")
        | ("src/components/ui/popover.tsx", "PopoverClose") => ComponentDef {
            render: popover::render_passthrough,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/popover.tsx", "PopoverPopup")
        | ("src/components/ui/popover.tsx", "PopoverContent") => ComponentDef {
            render: popover::render_popup,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/popover.tsx", "PopoverTitle") => ComponentDef {
            render: popover::render_title,
            a11y_role: Some("heading"),
            has_icon: false,
        },
        ("src/components/ui/tooltip.tsx", "Tooltip")
        | ("src/components/ui/tooltip.tsx", "TooltipTrigger")
        | ("src/components/ui/tooltip.tsx", "TooltipScrollDismissArea") => ComponentDef {
            render: tooltip::render_passthrough,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/tooltip.tsx", "TooltipPopup") => ComponentDef {
            render: tooltip::render_popup,
            a11y_role: Some("tooltip"),
            has_icon: false,
        },
        ("src/components/ui/sheet.tsx", "Sheet")
        | ("src/components/ui/sheet.tsx", "SheetPortal")
        | ("src/components/ui/sheet.tsx", "SheetBackdrop")
        | ("src/components/ui/sheet.tsx", "SheetOverlay")
        | ("src/components/ui/sheet.tsx", "SheetViewport") => ComponentDef {
            render: sheet::render_passthrough,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/sheet.tsx", "SheetPopup")
        | ("src/components/ui/sheet.tsx", "SheetContent") => ComponentDef {
            render: sheet::render_popup,
            a11y_role: Some("dialog"),
            has_icon: true, // close glyph
        },
        ("src/components/ui/sheet.tsx", "SheetHeader") => ComponentDef {
            render: sheet::render_header,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/sheet.tsx", "SheetTitle") => ComponentDef {
            render: sheet::render_title,
            a11y_role: Some("heading"),
            has_icon: false,
        },
        ("src/components/ui/sheet.tsx", "SheetDescription") => ComponentDef {
            render: sheet::render_description,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/menu.tsx", "Menu")
        | ("src/components/ui/menu.tsx", "DropdownMenu")
        | ("src/components/ui/menu.tsx", "MenuTrigger")
        | ("src/components/ui/menu.tsx", "DropdownMenuTrigger")
        | ("src/components/ui/menu.tsx", "DropdownMenuGroup")
        | ("src/components/ui/menu.tsx", "MenuSub")
        | ("src/components/ui/menu.tsx", "DropdownMenuSub")
        | ("src/components/ui/menu.tsx", "MenuSearchInput") => ComponentDef {
            render: menu::render_passthrough,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/menu.tsx", "MenuGroup") => ComponentDef {
            render: menu::render_group,
            a11y_role: Some("group"),
            has_icon: false,
        },
        ("src/components/ui/menu.tsx", "MenuPopup")
        | ("src/components/ui/menu.tsx", "DropdownMenuContent") => ComponentDef {
            render: menu::render_popup,
            a11y_role: Some("menu"),
            has_icon: false,
        },
        ("src/components/ui/menu.tsx", "MenuSubPopup")
        | ("src/components/ui/menu.tsx", "DropdownMenuSubContent") => ComponentDef {
            render: menu::render_sub_popup,
            a11y_role: Some("menu"),
            has_icon: false,
        },
        ("src/components/ui/menu.tsx", "MenuItem")
        | ("src/components/ui/menu.tsx", "DropdownMenuItem") => ComponentDef {
            render: menu::render_item,
            a11y_role: Some("menuitem"),
            has_icon: false,
        },
        ("src/components/ui/menu.tsx", "MenuItemLabel") => ComponentDef {
            render: menu::render_item_label,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/menu.tsx", "MenuSubTrigger")
        | ("src/components/ui/menu.tsx", "DropdownMenuSubTrigger") => ComponentDef {
            render: menu::render_sub_trigger,
            a11y_role: Some("menuitem"),
            has_icon: true, // chevron glyph
        },
        ("src/components/ui/menu.tsx", "MenuCheckboxItem")
        | ("src/components/ui/menu.tsx", "DropdownMenuCheckboxItem") => ComponentDef {
            render: menu::render_checkbox_item,
            a11y_role: Some("menuitemcheckbox"),
            has_icon: false,
        },
        ("src/components/ui/menu.tsx", "MenuRadioGroup") => ComponentDef {
            render: menu::render_radio_group,
            a11y_role: Some("group"),
            has_icon: false,
        },
        ("src/components/ui/menu.tsx", "DropdownMenuRadioGroup") => ComponentDef {
            render: menu::render_passthrough,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/menu.tsx", "MenuRadioItem")
        | ("src/components/ui/menu.tsx", "DropdownMenuRadioItem") => ComponentDef {
            render: menu::render_radio_item,
            a11y_role: Some("menuitemradio"),
            has_icon: false,
        },
        ("src/components/ui/menu.tsx", "MenuRadioItemIndicator") => ComponentDef {
            render: menu::render_radio_indicator,
            a11y_role: None,
            has_icon: true,
        },
        ("src/components/ui/menu.tsx", "MenuGroupLabel")
        | ("src/components/ui/menu.tsx", "DropdownMenuLabel") => ComponentDef {
            render: menu::render_group_label,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/menu.tsx", "MenuSeparator")
        | ("src/components/ui/menu.tsx", "DropdownMenuSeparator") => ComponentDef {
            render: menu::render_separator,
            a11y_role: Some("separator"),
            has_icon: false,
        },
        ("src/components/ui/menu.tsx", "MenuShortcut")
        | ("src/components/ui/menu.tsx", "DropdownMenuShortcut") => ComponentDef {
            render: menu::render_shortcut,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/menu.tsx", "MenuItemDetail") => ComponentDef {
            render: menu::render_item_detail,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/context-menu.tsx", "ContextMenu")
        | ("src/components/ui/context-menu.tsx", "ContextMenuSub") => ComponentDef {
            render: menu::render_context_root,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/context-menu.tsx", "ContextMenuTrigger") => ComponentDef {
            render: menu::render_passthrough,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/context-menu.tsx", "ContextMenuContent")
        | ("src/components/ui/context-menu.tsx", "ContextMenuSubPopup") => ComponentDef {
            render: menu::render_context_content,
            a11y_role: Some("menu"),
            has_icon: false,
        },
        ("src/components/ui/context-menu.tsx", "ContextMenuItem") => ComponentDef {
            render: menu::render_context_item,
            a11y_role: Some("menuitem"),
            has_icon: false,
        },
        ("src/components/ui/context-menu.tsx", "ContextMenuSeparator") => ComponentDef {
            render: menu::render_context_separator,
            a11y_role: Some("separator"),
            has_icon: false,
        },
        ("src/components/ui/context-menu.tsx", "ContextMenuSubTrigger") => ComponentDef {
            render: menu::render_context_sub_trigger,
            a11y_role: Some("menuitem"),
            has_icon: true,
        },
        ("src/components/ui/select.tsx", "Select") => ComponentDef {
            render: select::render_root,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/select.tsx", "SelectTrigger") => ComponentDef {
            render: select::render_trigger,
            a11y_role: Some("combobox"),
            has_icon: true, // chevron glyph
        },
        ("src/components/ui/select.tsx", "SelectValue") => ComponentDef {
            render: select::render_value,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/select.tsx", "SelectContent") => ComponentDef {
            render: select::render_content,
            a11y_role: Some("listbox"),
            has_icon: false,
        },
        ("src/components/ui/select.tsx", "SelectItem") => ComponentDef {
            render: select::render_item,
            a11y_role: Some("option"),
            has_icon: true, // check glyph when selected
        },
        ("src/components/ui/autocomplete.tsx", "Autocomplete") => ComponentDef {
            render: autocomplete::render_root,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/autocomplete.tsx", "AutocompleteInput") => ComponentDef {
            render: autocomplete::render_input,
            a11y_role: Some("combobox"),
            has_icon: false,
        },
        ("src/components/ui/autocomplete.tsx", "AutocompletePopup") => ComponentDef {
            render: autocomplete::render_popup,
            a11y_role: Some("listbox"),
            has_icon: false,
        },
        ("src/components/ui/autocomplete.tsx", "AutocompleteItem") => ComponentDef {
            render: autocomplete::render_item,
            a11y_role: Some("option"),
            has_icon: false,
        },
        ("src/components/ui/autocomplete.tsx", "AutocompleteGroup") => ComponentDef {
            render: autocomplete::render_group,
            a11y_role: Some("group"),
            has_icon: false,
        },
        ("src/components/ui/autocomplete.tsx", "AutocompleteCollection")
        | ("src/components/ui/autocomplete.tsx", "AutocompleteTrigger")
        | ("src/components/ui/autocomplete.tsx", "AutocompleteListVirtualized") => ComponentDef {
            render: autocomplete::render_passthrough,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/autocomplete.tsx", "AutocompleteGroupLabel")
        | ("src/components/ui/autocomplete.tsx", "AutocompleteListHeading") => ComponentDef {
            render: autocomplete::render_group_label,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/autocomplete.tsx", "AutocompleteEmpty") => ComponentDef {
            render: autocomplete::render_empty,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/autocomplete.tsx", "AutocompleteList") => ComponentDef {
            render: autocomplete::render_list,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/autocomplete.tsx", "AutocompleteClear") => ComponentDef {
            render: autocomplete::render_clear,
            a11y_role: Some("button"),
            has_icon: true,
        },
        ("src/components/ui/command.tsx", "CommandDialog")
        | ("src/components/ui/command.tsx", "CommandDialogTrigger")
        | ("src/components/ui/command.tsx", "CommandDialogBackdrop")
        | ("src/components/ui/command.tsx", "CommandDialogViewport")
        | ("src/components/ui/command.tsx", "Command")
        | ("src/components/ui/command.tsx", "CommandPanel")
        | ("src/components/ui/command.tsx", "CommandCollection")
        | ("src/components/ui/command.tsx", "CommandListVirtualized") => ComponentDef {
            render: command::render_passthrough,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/command.tsx", "CommandGroup") => ComponentDef {
            render: command::render_group,
            a11y_role: Some("group"),
            has_icon: false,
        },
        ("src/components/ui/command.tsx", "CommandDialogPopup") => ComponentDef {
            render: command::render_dialog_popup,
            a11y_role: Some("dialog"),
            has_icon: false,
        },
        ("src/components/ui/command.tsx", "CommandInput") => ComponentDef {
            render: command::render_input,
            a11y_role: Some("textbox"),
            has_icon: true, // search glyph
        },
        ("src/components/ui/command.tsx", "CommandList") => ComponentDef {
            render: command::render_list,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/command.tsx", "CommandListHeading")
        | ("src/components/ui/command.tsx", "CommandGroupLabel") => ComponentDef {
            render: command::render_group_label,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/command.tsx", "CommandItem") => ComponentDef {
            render: command::render_item,
            a11y_role: Some("option"),
            has_icon: false,
        },
        ("src/components/ui/command.tsx", "CommandShortcut") => ComponentDef {
            render: command::render_shortcut,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/command.tsx", "CommandFooter") => ComponentDef {
            render: command::render_footer,
            a11y_role: None,
            has_icon: false,
        },
        ("src/components/ui/command.tsx", "CommandFooterAction") => ComponentDef {
            render: command::render_footer_action,
            a11y_role: None,
            has_icon: false,
        },
        _ => return None,
    };
    Some(def)
}

pub mod alert;
pub mod autocomplete;
pub mod badge;
pub mod button;
pub mod command;
pub mod dialog;
pub mod input;
pub mod kbd;
pub mod menu;
pub mod overlay;
pub mod popover;
pub mod select;
pub mod separator;
pub mod sheet;
pub mod skeleton;
pub mod spinner;
pub mod surface;
pub mod switch;
pub mod toggle;
pub mod tooltip;
