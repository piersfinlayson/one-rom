// Copyright (C) 2027 Piers Finlayson <piers@piers.rocks>
//
// MIT License

//! The USB list: a pick list with each entry's board on the left and its serial
//! in a column on the right.  iced's pick list draws an entry in one font and
//! colour.

// The opening and closing, the command key scroll, the arrow, the menu and the
// highlight in it follow `pick_list.rs` and `overlay/menu.rs` in iced_widget
// 0.13, which has this notice:
//
// Copyright 2019 Héctor Ramón, Iced contributors
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

use iced::advanced::graphics::text::Paragraph;
use iced::advanced::layout::{self, Layout};
use iced::advanced::overlay;
use iced::advanced::renderer::{self, Quad, Renderer as _};
use iced::advanced::text::{self, Paragraph as _, Renderer as _, Text};
use iced::advanced::widget::{Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell};
use iced::alignment::{Horizontal, Vertical};
use iced::widget::Scrollable;
use iced::{
    Background, Color, Element, Event, Font, Length, Point, Rectangle, Renderer, Size, Theme,
    Vector, event, keyboard, mouse, touch,
};

use crate::style::Style;

// The padding at each end of a row, the room the closed list's arrow takes and
// the least space between the columns.
const PAD: f32 = 10.0;
const ARROW_ROOM: f32 = 32.0;
const GAP: f32 = 16.0;
// The width of iced's scrollbar, which is drawn over the right of the rows.
const SCROLLBAR: f32 = 10.0;

const SERIAL_SIZE: f32 = 13.0;
// Courier Prime is drawn this much lower so that it looks level with Michroma.
const SERIAL_DROP: f32 = 2.0;

/// One entry of the list.
pub struct Entry<T> {
    pub board: String,
    pub serial: Option<String>,
    pub value: T,
}

pub struct UsbList<'a, T, Message> {
    entries: Vec<Entry<T>>,
    selected: Option<Entry<T>>,
    on_selected: Box<dyn Fn(T) -> Message + 'a>,
}

impl<'a, T: PartialEq, Message> UsbList<'a, T, Message> {
    pub fn new(
        entries: Vec<Entry<T>>,
        selected: Option<Entry<T>>,
        on_selected: impl Fn(T) -> Message + 'a,
    ) -> Self {
        Self {
            entries,
            selected,
            on_selected: Box::new(on_selected),
        }
    }

    fn selected_index(&self) -> Option<usize> {
        let selected = self.selected.as_ref()?;
        self.entries.iter().position(|e| e.value == selected.value)
    }
}

struct State {
    open: bool,
    // The menu's highlighted row.
    highlighted: Option<usize>,
    modifiers: keyboard::Modifiers,
    menu: Tree,
}

// A line of text with 5px above and below, as iced's pick list has.
fn row_height() -> f32 {
    let size = Style::FONT_SIZE_SMALL.into();
    text::LineHeight::default().to_absolute(size).0 + 10.0
}

// A line of text, as the list draws and measures it.
fn line<C>(content: C, font: Font, size: f32, align: Horizontal) -> Text<C, Font> {
    Text {
        content,
        bounds: Size::new(f32::INFINITY, row_height()),
        size: size.into(),
        line_height: text::LineHeight::default(),
        font,
        horizontal_alignment: align,
        vertical_alignment: Vertical::Center,
        shaping: text::Shaping::Basic,
        wrapping: text::Wrapping::None,
    }
}

fn width(content: &str, font: Font, size: f32) -> f32 {
    Paragraph::with_text(line(content, font, size, Horizontal::Left)).min_width()
}

fn board_width(board: &str) -> f32 {
    width(board, Style::FONT_MICHROMA, Style::FONT_SIZE_SMALL.into())
}

fn serial_width(serial: &str) -> f32 {
    width(serial, Style::FONT_COURIER_REG, SERIAL_SIZE)
}

// The width both columns of an entry need.
fn entry_width<T>(entry: &Entry<T>) -> f32 {
    let serial = entry.serial.as_deref();
    board_width(&entry.board) + serial.map_or(0.0, |s| GAP + serial_width(s))
}

// The width left for a serial in a row, which ends `right` short of the row's
// right edge.
fn serial_room(board: &str, row: f32, right: f32) -> f32 {
    // Half a pixel over, so that rounding in the sums doesn't cut the widest.
    row - PAD - board_width(board) - GAP - right + 0.5
}

// `serial`, cut to end with "..." where it's wider than `room`.
fn cut_serial(serial: &str, room: f32) -> String {
    let mut kept = serial.to_string();
    if serial_width(&kept) <= room {
        return kept;
    }
    loop {
        kept.pop();
        let cut = format!("{kept}...");
        if serial_width(&cut) <= room || kept.is_empty() {
            return cut;
        }
    }
}

fn draw_entry<T>(
    renderer: &mut Renderer,
    entry: &Entry<T>,
    row: Rectangle,
    right: f32,
    highlighted: bool,
    viewport: &Rectangle,
) {
    let (board, serial) = if highlighted {
        (Style::COLOUR_BACKGROUND, Style::COLOUR_BACKGROUND)
    } else {
        (Style::COLOUR_TEXT, Style::COLOUR_TEXT_DIM)
    };
    let mut fill = |text: Text<String, Font>, x: f32, y: f32, colour: Color| {
        renderer.fill_text(text, Point::new(x, y), colour, *viewport);
    };
    fill(
        line(
            entry.board.clone(),
            Style::FONT_MICHROMA,
            Style::FONT_SIZE_SMALL.into(),
            Horizontal::Left,
        ),
        row.x + PAD,
        row.center_y(),
        board,
    );
    if let Some(text) = &entry.serial {
        let cut = cut_serial(text, serial_room(&entry.board, row.width, right));
        fill(
            line(cut, Style::FONT_COURIER_REG, SERIAL_SIZE, Horizontal::Right),
            row.x + row.width - right,
            row.center_y() + SERIAL_DROP,
            serial,
        );
    }
}

fn is_press(event: &Event) -> bool {
    matches!(
        event,
        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
            | Event::Touch(touch::Event::FingerPressed { .. })
    )
}

fn pointer_over(layout: Layout<'_>, cursor: mouse::Cursor) -> mouse::Interaction {
    if cursor.is_over(layout.bounds()) {
        mouse::Interaction::Pointer
    } else {
        mouse::Interaction::default()
    }
}

impl<T, Message> Widget<Message, Theme, Renderer> for UsbList<'_, T, Message>
where
    T: Clone + PartialEq,
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State {
            open: false,
            highlighted: None,
            modifiers: keyboard::Modifiers::default(),
            menu: Tree::empty(),
        })
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Shrink)
    }

    fn layout(&self, _: &mut Tree, _: &Renderer, limits: &layout::Limits) -> layout::Node {
        let entries = self.entries.iter().chain(&self.selected);
        let widest = entries.map(entry_width).fold(0.0, f32::max);
        let wanted = Size::new(PAD + widest + ARROW_ROOM, row_height());
        layout::Node::new(limits.resolve(Length::Shrink, Length::Shrink, wanted))
    }

    fn on_event(
        &mut self,
        tree: &mut Tree,
        event: Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &Renderer,
        _: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _: &Rectangle,
    ) -> event::Status {
        let over = cursor.is_over(layout.bounds());
        let selected = self.selected_index();
        let state = tree.state.downcast_mut::<State>();
        if is_press(&event) {
            if state.open {
                // The menu didn't take it, so this closes the list.
                state.open = false;
            } else if over {
                state.open = true;
                state.highlighted = selected;
            } else {
                return event::Status::Ignored;
            }
            return event::Status::Captured;
        }
        match event {
            Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) => {
                state.modifiers = modifiers;
            }
            // Scrolling with the command key picks the next or previous entry.
            Event::Mouse(mouse::Event::WheelScrolled {
                delta: mouse::ScrollDelta::Lines { y, .. },
            }) if over && !state.open && state.modifiers.command() => {
                let next = if y < 0.0 {
                    Some(selected.map_or(0, |i| i + 1))
                } else if y > 0.0 {
                    selected.unwrap_or(self.entries.len()).checked_sub(1)
                } else {
                    None
                };
                if let Some(entry) = next.and_then(|i| self.entries.get(i)) {
                    shell.publish((self.on_selected)(entry.value.clone()));
                }
                return event::Status::Captured;
            }
            Event::Keyboard(_) | Event::Mouse(_) | Event::Window(_) | Event::Touch(_) => {}
        }
        event::Status::Ignored
    }

    fn mouse_interaction(
        &self,
        _: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &Rectangle,
        _: &Renderer,
    ) -> mouse::Interaction {
        pointer_over(layout, cursor)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        _: &Theme,
        _: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let hovered = !tree.state.downcast_ref::<State>().open && cursor.is_over(bounds);
        let background = if hovered {
            Style::COLOUR_GOLD
        } else {
            Style::COLOUR_BACKGROUND
        };
        renderer.fill_quad(
            Quad {
                bounds,
                border: Style::BUTTON_BORDER,
                ..Quad::default()
            },
            Background::Color(background),
        );
        let arrow = line(
            Renderer::ARROW_DOWN_ICON.to_string(),
            Renderer::ICON_FONT,
            renderer.default_size().0,
            Horizontal::Right,
        );
        let at = Point::new(bounds.x + bounds.width - PAD, bounds.center_y());
        renderer.fill_text(arrow, at, Style::COLOUR_TEXT, *viewport);
        if let Some(entry) = &self.selected {
            draw_entry(renderer, entry, bounds, ARROW_ROOM, hovered, viewport);
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'_>,
        _: &Renderer,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        let state = tree.state.downcast_mut::<State>();
        if !state.open {
            return None;
        }
        let rows = Rows {
            entries: &self.entries,
            on_selected: &*self.on_selected,
            open: &mut state.open,
            highlighted: &mut state.highlighted,
        };
        let list = Scrollable::new(Element::new(rows));
        state
            .menu
            .diff(&list as &dyn Widget<Message, Theme, Renderer>);
        Some(overlay::Element::new(Box::new(Menu {
            position: layout.position() + translation,
            target: layout.bounds().size(),
            tree: &mut state.menu,
            list,
        })))
    }
}

impl<'a, T, Message> From<UsbList<'a, T, Message>> for Element<'a, Message>
where
    T: Clone + PartialEq + 'a,
    Message: 'a,
{
    fn from(list: UsbList<'a, T, Message>) -> Self {
        Element::new(list)
    }
}

// The open list, above or below the closed one.
struct Menu<'a, Message> {
    position: Point,
    // The closed list's size.
    target: Size,
    tree: &'a mut Tree,
    list: Scrollable<'a, Message>,
}

impl<Message> overlay::Overlay<Message, Theme, Renderer> for Menu<'_, Message> {
    fn layout(&mut self, renderer: &Renderer, bounds: Size) -> layout::Node {
        let below = bounds.height - (self.position.y + self.target.height);
        let above = self.position.y;
        let room = Size::new(bounds.width - self.position.x, below.max(above));
        let limits = layout::Limits::new(Size::ZERO, room).width(self.target.width);
        let node = self.list.layout(self.tree, renderer, &limits);
        let height = node.size().height;
        node.move_to(if below > above {
            self.position + Vector::new(0.0, self.target.height)
        } else {
            self.position - Vector::new(0.0, height)
        })
    }

    fn on_event(
        &mut self,
        event: Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
    ) -> event::Status {
        let bounds = layout.bounds();
        self.list.on_event(
            self.tree, event, layout, cursor, renderer, clipboard, shell, &bounds,
        )
    }

    fn mouse_interaction(
        &self,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.list
            .mouse_interaction(self.tree, layout, cursor, viewport, renderer)
    }

    fn draw(
        &self,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
    ) {
        let bounds = layout.bounds();
        renderer.fill_quad(
            Quad {
                bounds,
                border: Style::BUTTON_BORDER,
                ..Quad::default()
            },
            Background::Color(Style::COLOUR_BACKGROUND),
        );
        self.list
            .draw(self.tree, renderer, theme, style, layout, cursor, &bounds);
    }
}

// The menu's rows, which the menu scrolls.
struct Rows<'a, T, Message> {
    entries: &'a [Entry<T>],
    on_selected: &'a dyn Fn(T) -> Message,
    open: &'a mut bool,
    highlighted: &'a mut Option<usize>,
}

impl<T: Clone, Message> Rows<'_, T, Message> {
    // `at` is where the cursor is in the rows.  The list can be read again, or
    // scrolled, without the cursor moving, so a press picks the row under it
    // now.
    fn handle(
        &mut self,
        event: &Event,
        at: Option<Point>,
        shell: &mut Shell<'_, Message>,
    ) -> event::Status {
        let Some(at) = at else {
            return event::Status::Ignored;
        };
        let row = (at.y / row_height()) as usize;
        if is_press(event) {
            if let Some(entry) = self.entries.get(row) {
                shell.publish((self.on_selected)(entry.value.clone()));
                *self.open = false;
                return event::Status::Captured;
            }
        } else if matches!(event, Event::Mouse(mouse::Event::CursorMoved { .. })) {
            *self.highlighted = Some(row);
        }
        event::Status::Ignored
    }
}

impl<T: Clone, Message> Widget<Message, Theme, Renderer> for Rows<'_, T, Message> {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }

    fn layout(&self, _: &mut Tree, _: &Renderer, limits: &layout::Limits) -> layout::Node {
        let wanted = Size::new(0.0, row_height() * self.entries.len() as f32);
        layout::Node::new(limits.resolve(Length::Fill, Length::Shrink, wanted))
    }

    fn on_event(
        &mut self,
        _: &mut Tree,
        event: Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &Renderer,
        _: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _: &Rectangle,
    ) -> event::Status {
        self.handle(&event, cursor.position_in(layout.bounds()), shell)
    }

    fn mouse_interaction(
        &self,
        _: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &Rectangle,
        _: &Renderer,
    ) -> mouse::Interaction {
        pointer_over(layout, cursor)
    }

    fn draw(
        &self,
        _: &Tree,
        renderer: &mut Renderer,
        _: &Theme,
        _: &renderer::Style,
        layout: Layout<'_>,
        _: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let scrolls = viewport.height < bounds.height;
        let right = if scrolls { PAD + SCROLLBAR } else { PAD };
        for (i, entry) in self.entries.iter().enumerate() {
            let row = Rectangle {
                y: bounds.y + row_height() * i as f32,
                height: row_height(),
                ..bounds
            };
            if !row.intersects(viewport) {
                continue;
            }
            let highlighted = *self.highlighted == Some(i);
            if highlighted {
                let border = Style::BUTTON_BORDER;
                renderer.fill_quad(
                    Quad {
                        bounds: Rectangle {
                            x: row.x + border.width,
                            width: row.width - border.width * 2.0,
                            ..row
                        },
                        border: iced::border::rounded(border.radius),
                        ..Quad::default()
                    },
                    Background::Color(Style::COLOUR_GOLD),
                );
            }
            draw_entry(renderer, entry, row, right, highlighted, viewport);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use iced::advanced::graphics::text::font_system;

    use super::*;
    use crate::style::{font_courier_reg_bytes, font_michroma_bytes};

    // The list's room in the smallest window, measured from the app's layout.
    const ROOM_AT_MIN_WINDOW: f32 = 302.7;

    fn load_fonts() {
        let mut fonts = font_system().write().unwrap();
        fonts.load_font(Cow::Borrowed(font_michroma_bytes()));
        fonts.load_font(Cow::Borrowed(font_courier_reg_bytes()));
    }

    #[test]
    fn a_serial_is_cut_only_where_there_is_no_room_for_it() {
        load_fonts();
        let serial = "ACME-REPLACEMENT-ROM-0000000001";
        assert_eq!(cut_serial(serial, serial_width(serial)), serial);

        let room = serial_width(serial) / 2.0;
        let cut = cut_serial(serial, room);
        // The "..." is the agreed form, so it's quoted.
        let kept = cut.strip_suffix("...").unwrap();
        assert!(serial.starts_with(kept));
        assert!(serial_width(&cut) <= room);
        let longer = format!("{}...", &serial[..kept.len() + 1]);
        assert!(serial_width(&longer) > room);
    }

    #[test]
    fn an_l_board_and_its_chip_id_fit_at_the_smallest_window() {
        load_fonts();
        let chip_id = "FFFFFFFFFFFFFFFF";
        for board in ["Fire 28 D (L)", "Fire 32 B (L)", "Fire 40 B (L)"] {
            // The closed list has less room than the open one.
            let room = serial_room(board, ROOM_AT_MIN_WINDOW, ARROW_ROOM);
            assert_eq!(cut_serial(chip_id, room), chip_id, "{board}");
        }
    }

    // Presses `row` of the open menu.  Returns what was picked and whether the
    // menu is still open.
    fn press(values: &[u32], highlighted: usize, row: usize) -> (Option<u32>, bool) {
        let entries: Vec<_> = values
            .iter()
            .map(|&value| Entry {
                board: "Fire".to_string(),
                serial: None,
                value,
            })
            .collect();
        let mut open = true;
        let mut highlighted = Some(highlighted);
        let mut messages = Vec::new();
        let mut rows = Rows {
            entries: &entries,
            on_selected: &|value| value,
            open: &mut open,
            highlighted: &mut highlighted,
        };
        let event = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
        let at = Point::new(1.0, (row as f32 + 0.5) * row_height());
        rows.handle(&event, Some(at), &mut Shell::new(&mut messages));
        (messages.pop(), open)
    }

    #[test]
    fn a_press_picks_what_is_under_it_after_the_list_changes() {
        // Row 1 was highlighted, and the list is read again in another order.
        assert_eq!(press(&[20, 10, 30], 1, 0), (Some(20), false));
        // The highlighted row has gone.
        assert_eq!(press(&[10], 1, 0), (Some(10), false));
        // So has the row pressed.
        assert_eq!(press(&[10], 1, 1), (None, true));
        assert_eq!(press(&[], 0, 0), (None, true));
    }
}
