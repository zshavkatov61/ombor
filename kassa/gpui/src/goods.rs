//! Вкладка «Товары»: поиск по 5 000 поддельных товаров и виртуальная таблица.

use crate::catalog::Catalog;
use crate::num::{self, MONEY, QTY};
use crate::look::{self, Glass};
use gpui_kit::component::{
    Sizable as _, StyledExt as _, h_flex,
    input::{Input, InputEvent, InputState},
    table::{Column, DataTable, TableDelegate, TableState},
    v_flex,
};
use gpui_kit::*;
use std::rc::Rc;

pub struct Goods {
    catalog: Rc<Catalog>,
    rows: Vec<usize>,
}

impl Goods {
    fn filter(&mut self, query: &str) {
        let query = query.trim().to_lowercase();
        self.rows = self
            .catalog
            .products
            .iter()
            .enumerate()
            .filter(|(_, p)| query.is_empty() || p.barcode.contains(&query) || p.name.to_lowercase().contains(&query))
            .map(|(ix, _)| ix)
            .collect();
    }

    fn text(&self, row: usize, col: usize) -> SharedString {
        let Some(p) = self.rows.get(row).map(|ix| &self.catalog.products[*ix]) else {
            return SharedString::default();
        };
        match col {
            0 => p.barcode.clone().into(),
            1 => p.name.clone().into(),
            2 => p.unit.into(),
            3 => num::pretty(p.price, MONEY).into(),
            _ => num::pretty(p.stock, QTY).into(),
        }
    }
}

impl TableDelegate for Goods {
    fn columns_count(&self, _: &App) -> usize {
        5
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, col: usize, _: &App) -> Column {
        match col {
            0 => Column::new("barcode", "Штрихкод").width(px(160.)),
            1 => Column::new("name", "Наименование").width(px(480.)),
            2 => Column::new("unit", "Ед.").width(px(60.)),
            3 => Column::new("price", "Цена").width(px(130.)).text_right(),
            _ => Column::new("stock", "Остаток").width(px(120.)).text_right(),
        }
    }

    fn render_td(&mut self, row: usize, col: usize, _: &mut Window, _: &mut Context<TableState<Self>>) -> impl IntoElement {
        div().child(self.text(row, col))
    }

    fn cell_label(&self, row: usize, col: usize, _: &App) -> Option<SharedString> {
        Some(self.text(row, col))
    }
}

pub struct GoodsView {
    search: Entity<InputState>,
    table: Entity<TableState<Goods>>,
    _subs: Vec<Subscription>,
}

impl GoodsView {
    pub fn new(catalog: Rc<Catalog>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Поиск: название или штрихкод"));
        let mut goods = Goods { catalog, rows: Vec::new() };
        goods.filter("");
        let table = cx.new(|cx| TableState::new(goods, window, cx).row_selectable(true).sortable(false));
        let subs = vec![cx.subscribe(&search, |this, search, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                let query = search.read(cx).value().to_string();
                this.table.update(cx, |table, cx| {
                    table.delegate_mut().filter(&query);
                    table.refresh(cx);
                    cx.notify();
                });
                cx.notify();
            }
        })];
        Self { search, table, _subs: subs }
    }

    pub fn focus_search(&self, window: &mut Window, cx: &mut App) {
        self.search.update(cx, |s, cx| s.focus(window, cx));
    }
}

impl Render for GoodsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.table.read(cx).delegate().rows.len();
        v_flex()
            .size_full()
            .p_4()
            .gap_3()
            .child(
                look::glass(h_flex().gap_3().items_center().p(px(6.)).pr_4(), Glass::Regular, px(18.), cx)
                    .child(div().flex_1().child(Input::new(&self.search).large().cleanable(true)))
                    .child(div().text_sm().font_semibold().child(format!("Найдено: {count}"))),
            )
            .child(
                look::glass(div().flex_1().min_h_0().p(px(4.)), Glass::Thick, px(22.), cx).child(
                    div().size_full().rounded(px(18.)).overflow_hidden().child(DataTable::new(&self.table).stripe(true)),
                ),
            )
    }
}
