//! Сервер Ombor: API и WebSocket касс, кабинет компании, админка сервиса.
//!
//! Один процесс на Tokio вместо Django, Gunicorn, Daphne, Celery и Redis.
//! База та же (схема Django), см. migrations/ и db.rs.

pub mod app;
pub mod auth;
pub mod cli;
pub mod config;
pub mod db;
pub mod error;
pub mod events;
pub mod i18n;
pub mod models;
pub mod num;
pub mod schema;
pub mod time;
pub mod web;

pub mod domain;

pub mod api;

pub mod cabinet;

pub mod admin;
