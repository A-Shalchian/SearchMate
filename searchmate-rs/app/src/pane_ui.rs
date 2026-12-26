use crate::{Explorer, Row};
use slint::{ModelRc, SharedString};

/// One side of the window. Slint has a separate property for each pane, and this picks the right one.
pub struct PaneUi {
    pub win: Explorer,
    pub right: bool,
}

macro_rules! pick {
    ($self:ident, $left:ident, $right:ident $(, $value:expr)?) => {
        if $self.right { $self.win.$right($($value)?) } else { $self.win.$left($($value)?) }
    };
}

impl PaneUi {
    fn side(&self) -> i32 {
        self.right as i32
    }

    pub fn focus_list(&self) {
        self.win.invoke_focus_list(self.side());
    }

    pub fn reveal(&self, row: i32) {
        self.win.invoke_reveal(self.side(), row);
    }

    /// The row at a window position, -1 for empty space, -2 outside this pane.
    pub fn row_at(&self, x: f32, y: f32) -> i32 {
        self.win.invoke_row_at(self.side(), x, y)
    }

    pub fn set_rows(&self, value: ModelRc<Row>) {
        pick!(self, set_left_rows, set_right_rows, value)
    }

    pub fn get_selected(&self) -> i32 {
        pick!(self, get_left_selected, get_right_selected)
    }

    pub fn set_selected(&self, value: i32) {
        pick!(self, set_left_selected, set_right_selected, value)
    }

    pub fn get_scroll_y(&self) -> f32 {
        pick!(self, get_left_scroll_y, get_right_scroll_y)
    }

    pub fn set_scroll_y(&self, value: f32) {
        pick!(self, set_left_scroll_y, set_right_scroll_y, value)
    }

    pub fn set_message(&self, value: SharedString) {
        pick!(self, set_left_message, set_right_message, value)
    }

    pub fn set_bin(&self, value: bool) {
        pick!(self, set_left_bin, set_right_bin, value)
    }

    pub fn set_searching(&self, value: bool) {
        pick!(self, set_left_searching, set_right_searching, value)
    }

    pub fn set_sort_column(&self, value: i32) {
        pick!(self, set_left_sort_column, set_right_sort_column, value)
    }

    pub fn set_sort_ascending(&self, value: bool) {
        pick!(self, set_left_sort_ascending, set_right_sort_ascending, value)
    }

    pub fn get_view(&self) -> i32 {
        pick!(self, get_left_view, get_right_view)
    }

    pub fn set_view(&self, value: i32) {
        pick!(self, set_left_view, set_right_view, value)
    }

    pub fn get_renaming(&self) -> i32 {
        pick!(self, get_left_renaming, get_right_renaming)
    }

    pub fn set_renaming(&self, value: i32) {
        pick!(self, set_left_renaming, set_right_renaming, value)
    }

    pub fn set_rename_stem(&self, value: i32) {
        pick!(self, set_left_rename_stem, set_right_rename_stem, value)
    }

    pub fn get_rename_id(&self) -> i32 {
        pick!(self, get_left_rename_id, get_right_rename_id)
    }

    pub fn set_rename_id(&self, value: i32) {
        pick!(self, set_left_rename_id, set_right_rename_id, value)
    }

    pub fn set_selection_count(&self, value: i32) {
        pick!(self, set_left_selection_count, set_right_selection_count, value)
    }

    pub fn set_zip_folder(&self, value: SharedString) {
        pick!(self, set_left_zip_folder, set_right_zip_folder, value)
    }

    pub fn set_folder_selected(&self, value: bool) {
        pick!(self, set_left_folder_selected, set_right_folder_selected, value)
    }

    pub fn set_program_selected(&self, value: bool) {
        pick!(self, set_left_program_selected, set_right_program_selected, value)
    }

    pub fn set_picture_selected(&self, value: bool) {
        pick!(self, set_left_picture_selected, set_right_picture_selected, value)
    }

    pub fn set_drop_row(&self, value: i32) {
        pick!(self, set_left_drop_row, set_right_drop_row, value)
    }

    pub fn get_page_rows(&self) -> i32 {
        pick!(self, get_left_page_rows, get_right_page_rows)
    }

    pub fn get_columns(&self) -> i32 {
        pick!(self, get_left_columns, get_right_columns)
    }
}
