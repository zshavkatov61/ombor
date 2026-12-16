// Админка Ombor: небольшие удобства поверх страниц, которые рисует сервер. Без скрипта
// всё работает: формы отправляются, ссылки ведут куда нужно.
(function () {
  "use strict";

  var THEME_KEY = "ombor-admin-theme";

  function $(selector, root) { return (root || document).querySelector(selector); }
  function $$(selector, root) { return Array.prototype.slice.call((root || document).querySelectorAll(selector)); }

  // Русские формы множественного числа (как в каталогах Django).
  function plural(n, forms) {
    var n10 = n % 10, n100 = n % 100;
    if (n10 === 1 && n100 !== 11) return forms[0];
    if (n10 >= 2 && n10 <= 4 && (n100 < 12 || n100 > 14)) return forms[1];
    return forms[2];
  }

  // ------------------------------------------------------------ тема

  function setTheme(theme) {
    var root = document.documentElement;
    if (theme === "light" || theme === "dark") root.setAttribute("data-theme", theme);
    else root.removeAttribute("data-theme");
    try { localStorage.setItem(THEME_KEY, theme); } catch (e) { /* приватный режим */ }
  }

  function cycleTheme() {
    var current = "auto";
    try { current = localStorage.getItem(THEME_KEY) || "auto"; } catch (e) { /* нет хранилища */ }
    var prefersDark = window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches;
    // Как в Django: из «авто» сначала в противоположную системе тему.
    var order = prefersDark ? ["auto", "light", "dark"] : ["auto", "dark", "light"];
    setTheme(order[(order.indexOf(current) + 1) % order.length]);
  }

  // ------------------------------------------------------------ боковая панель

  function initSidebar() {
    var sidebar = $("#sidebar");
    if (!sidebar) return;
    $$("[data-sidebar-toggle]").forEach(function (button) {
      button.addEventListener("click", function () { sidebar.classList.toggle("open"); });
    });
    $$("[data-sidebar-close]").forEach(function (el) {
      el.addEventListener("click", function () { sidebar.classList.remove("open"); });
    });
    var filter = $("[data-nav-filter]", sidebar);
    if (filter) {
      filter.addEventListener("input", function () {
        var term = filter.value.trim().toLowerCase();
        $$("[data-nav-group]", sidebar).forEach(function (group) {
          var visible = 0;
          $$("[data-nav-item]", group).forEach(function (item) {
            var show = !term || item.textContent.toLowerCase().indexOf(term) !== -1;
            item.hidden = !show;
            if (show) visible += 1;
          });
          group.hidden = visible === 0;
        });
      });
    }
    var active = $(".nav-item.active", sidebar);
    if (active && active.scrollIntoView) active.scrollIntoView({ block: "nearest" });
  }

  // ------------------------------------------------------------ сообщения

  function initToasts() {
    $$("[data-toast]").forEach(function (toast) {
      function close() {
        toast.classList.add("leaving");
        setTimeout(function () { toast.remove(); }, 250);
      }
      var button = $("[data-dismiss]", toast);
      if (button) button.addEventListener("click", close);
      if (toast.classList.contains("toast-success") || toast.classList.contains("toast-info")) {
        setTimeout(close, 7000);
      }
    });
  }

  // ------------------------------------------------------------ список: действия и фильтры

  function initActions() {
    var box = $("[data-actions]");
    var form = $("#changelist-form");
    if (!box || !form) return;
    var toggle = $("#action-toggle");
    var checkboxes = $$("input.action-select", form);
    var counter = $(".action-counter", box);
    var total = parseInt(counter ? counter.getAttribute("data-actions-icnt") : "0", 10) || checkboxes.length;
    var across = $("input.select-across", box);
    var question = $(".question", box), all = $(".all", box), clear = $(".clear", box);

    function show(el, on) { if (el) el.classList.toggle("hidden", !on); }

    function update() {
      var selected = checkboxes.filter(function (c) { return c.checked; }).length;
      checkboxes.forEach(function (c) {
        var row = c.closest("tr");
        if (row) row.classList.toggle("selected", c.checked);
      });
      if (counter) {
        counter.textContent = plural(selected, ["Выбран ", "Выбрано ", "Выбрано "]) + selected + " из " + total;
      }
      if (toggle) toggle.checked = selected === checkboxes.length && selected > 0;
      var everything = selected === checkboxes.length && selected > 0;
      if (!everything) {
        if (across) across.value = "0";
        show(question, false); show(all, false); show(clear, false); show(counter, true);
      } else if (across && across.value === "1") {
        show(question, false); show(all, true); show(clear, true); show(counter, false);
      } else {
        show(question, true); show(all, false); show(clear, false); show(counter, true);
      }
    }

    if (toggle) {
      toggle.addEventListener("click", function () {
        checkboxes.forEach(function (c) { c.checked = toggle.checked; });
        update();
      });
    }
    var last = null;
    checkboxes.forEach(function (c) {
      c.addEventListener("click", function (event) {
        // Shift+щелчок отмечает диапазон, как в Django.
        if (event.shiftKey && last && last !== c) {
          var a = checkboxes.indexOf(last), b = checkboxes.indexOf(c);
          var from = Math.min(a, b), to = Math.max(a, b);
          for (var i = from; i <= to; i += 1) checkboxes[i].checked = c.checked;
        }
        last = c;
        update();
      });
    });
    if (question) {
      var link = $("a", question);
      if (link) link.addEventListener("click", function (event) {
        event.preventDefault();
        if (across) across.value = "1";
        update();
      });
    }
    if (clear) {
      var clearLink = $("a", clear);
      if (clearLink) clearLink.addEventListener("click", function (event) {
        event.preventDefault();
        checkboxes.forEach(function (c) { c.checked = false; });
        if (toggle) toggle.checked = false;
        if (across) across.value = "0";
        update();
      });
    }
    update();
  }

  function initFilters() {
    var panel = $("[data-filters]");
    $$("[data-filters-toggle]").forEach(function (button) {
      button.addEventListener("click", function () { if (panel) panel.classList.toggle("open"); });
    });
  }

  // ------------------------------------------------------------ поля формы

  function tashkentNow() {
    var parts = {};
    try {
      new Intl.DateTimeFormat("en-CA", {
        timeZone: "Asia/Tashkent", year: "numeric", month: "2-digit", day: "2-digit",
        hour: "2-digit", minute: "2-digit", second: "2-digit", hourCycle: "h23"
      }).formatToParts(new Date()).forEach(function (p) { parts[p.type] = p.value; });
      return { date: parts.year + "-" + parts.month + "-" + parts.day, time: parts.hour + ":" + parts.minute + ":" + parts.second };
    } catch (e) {
      var d = new Date();
      var pad = function (n) { return (n < 10 ? "0" : "") + n; };
      return { date: d.getFullYear() + "-" + pad(d.getMonth() + 1) + "-" + pad(d.getDate()), time: pad(d.getHours()) + ":" + pad(d.getMinutes()) + ":" + pad(d.getSeconds()) };
    }
  }

  function initDatetime() {
    $$("[data-now]").forEach(function (button) {
      button.addEventListener("click", function () {
        var box = button.closest(".datetime");
        if (!box) return;
        var now = tashkentNow();
        var date = $("input[type=date]", box), time = $("input[type=time]", box);
        if (date) date.value = now.date;
        if (time) time.value = now.time;
      });
    });
  }

  // Двойной список (filter_horizontal): доступные слева, выбранные справа.
  function initDual() {
    $$("select[data-dual]").forEach(function (source) {
      var title = source.getAttribute("data-title") || "";
      var wrap = document.createElement("div");
      wrap.className = "dual";
      var available = document.createElement("select");
      available.multiple = true;
      available.setAttribute("aria-label", "Доступные " + title);
      var chosen = source;
      var leftBox = box("Доступные " + title, available, "Начните вводить текст в этом поле, чтобы отфитровать список доступных " + title + ".");
      var controls = document.createElement("div");
      controls.className = "dual-controls";
      var add = button("→", "Выбрать отмеченные " + title);
      var remove = button("←", "Удалить отмеченные " + title);
      controls.appendChild(add);
      controls.appendChild(remove);
      source.parentNode.insertBefore(wrap, source);
      var rightBox = box("Выбранные " + title, chosen, "Набирайте символы в этом поле, чтобы отфильтровать список выбранных " + title + ".");
      wrap.appendChild(leftBox.el);
      wrap.appendChild(controls);
      wrap.appendChild(rightBox.el);
      var addAll = linkButton("Выбрать все " + title), removeAll = linkButton("Удалить все " + title);
      leftBox.el.appendChild(addAll);
      rightBox.el.appendChild(removeAll);

      $$("option", source).forEach(function (option) {
        if (!option.selected) available.appendChild(option);
      });
      $$("option", chosen).forEach(function (option) { option.selected = false; });

      function move(from, to, onlySelected) {
        $$("option", from).forEach(function (option) {
          if ((!onlySelected || option.selected) && !option.hidden) {
            option.selected = false;
            to.appendChild(option);
          }
        });
        sort(to);
      }
      function sort(select) {
        var options = $$("option", select);
        options.sort(function (a, b) { return a.text.localeCompare(b.text, "ru"); });
        options.forEach(function (o) { select.appendChild(o); });
      }
      add.addEventListener("click", function () { move(available, chosen, true); });
      remove.addEventListener("click", function () { move(chosen, available, true); });
      addAll.addEventListener("click", function () { move(available, chosen, false); });
      removeAll.addEventListener("click", function () { move(chosen, available, false); });
      available.addEventListener("dblclick", function () { move(available, chosen, true); });
      chosen.addEventListener("dblclick", function () { move(chosen, available, true); });
      [leftBox, rightBox].forEach(function (b) {
        b.filter.addEventListener("input", function () {
          var term = b.filter.value.trim().toLowerCase();
          $$("option", b.select).forEach(function (o) { o.hidden = o.getAttribute("data-out") === "1" || (term && o.text.toLowerCase().indexOf(term) === -1); });
        });
      });
      var form = source.closest("form");
      if (form) form.addEventListener("submit", function () {
        $$("option", chosen).forEach(function (o) { o.selected = true; });
      });
      // Admin.grouped: показываются варианты одной группы (например, склады выбранной компании).
      // Выбранные из другой группы уходят обратно в доступные и запоминаются: если группу
      // вернут, они снова станут выбранными. group = null — скрыть всё (поле не нужно).
      var kept = {};
      source.omborSetGroup = function (group) {
        $$("option", chosen).forEach(function (o) {
          if (o.getAttribute("data-group") !== group) { kept[o.value] = true; available.appendChild(o); }
        });
        $$("option", available).forEach(function (o) {
          if (group !== null && o.getAttribute("data-group") === group && kept[o.value]) { delete kept[o.value]; chosen.appendChild(o); }
        });
        var visible = 0;
        [available, chosen].forEach(function (select) {
          $$("option", select).forEach(function (o) {
            var out = o.getAttribute("data-group") !== group;
            o.setAttribute("data-out", out ? "1" : "0");
            o.hidden = out;
            if (!out) visible++;
          });
          sort(select);
        });
        return visible;
      };
    });

    function box(heading, select, hint) {
      var el = document.createElement("div");
      el.className = "dual-box";
      var h = document.createElement("h3");
      h.textContent = heading;
      var filter = document.createElement("input");
      filter.type = "search";
      filter.placeholder = "Фильтр";
      filter.title = hint;
      filter.setAttribute("aria-label", hint);
      el.appendChild(h);
      el.appendChild(filter);
      el.appendChild(select);
      return { el: el, filter: filter, select: select };
    }
    function button(text, label) {
      var b = document.createElement("button");
      b.type = "button";
      b.className = "btn btn-small";
      b.textContent = text;
      b.title = label;
      b.setAttribute("aria-label", label);
      return b;
    }
    function linkButton(text) {
      var b = document.createElement("button");
      b.type = "button";
      b.className = "btn btn-small dual-all";
      b.textContent = text;
      return b;
    }
  }

  // Поиск связанного объекта во всплывающем окне (raw_id_fields).
  function initLookups() {
    $$("[data-lookup-for]").forEach(function (link) {
      link.addEventListener("click", function (event) {
        event.preventDefault();
        var target = link.getAttribute("data-lookup-for");
        var popup = window.open(link.href, "lookup_" + target, "height=600,width=980,resizable=yes,scrollbars=yes");
        if (popup) popup.focus();
      });
    });
    window.omborLookupChosen = function (name, value, label) {
      var id = name.replace(/^lookup_/, "");
      var input = document.getElementById(id);
      if (!input) return;
      if (input.hasAttribute("data-many") && input.value) {
        var values = input.value.split(",").map(function (v) { return v.trim(); }).filter(Boolean);
        if (values.indexOf(value) === -1) values.push(value);
        input.value = values.join(",");
      } else {
        input.value = value;
        var holder = document.querySelector('[data-label-for="' + id + '"]');
        if (holder) holder.textContent = label || "";
      }
      input.dispatchEvent(new Event("change", { bubbles: true }));
    };
    $$("a[data-lookup-value]").forEach(function (link) {
      link.addEventListener("click", function (event) {
        if (!window.opener || !window.opener.omborLookupChosen) return;
        event.preventDefault();
        window.opener.omborLookupChosen(window.name, link.getAttribute("data-lookup-value"), link.getAttribute("data-lookup-label"));
        window.close();
      });
    });
  }

  // Фильтры окна выбора: значение ставит фильтр, пустое убирает. Остальное в адресе
  // (_popup, _to_field) не трогается, поэтому вызывать можно сколько угодно раз.
  function setLookupFilters(lookup, filters) {
    if (!lookup) return;
    var url = new URL(lookup.getAttribute("href"), window.location.href);
    Object.keys(filters).forEach(function (key) {
      if (filters[key]) url.searchParams.set(key, filters[key]);
      else url.searchParams.delete(key);
    });
    lookup.setAttribute("href", url.pathname + url.search);
  }

  // Номер компании из поля формы. Сервер принимает его и с пробелами вокруг, а фильтр окна
  // с пробелами неверный, и окно показало бы места всех компаний; не число — без фильтра.
  function companyId(company) {
    var id = company ? company.value.trim() : "";
    return /^\d+$/.test(id) ? id : "";
  }

  // Поле скрывается вместе со строкой формы; значение откладывается и возвращается, если поле
  // снова нужно (случайно переключили и вернули). У флажка значение — отметка. Возвращает sync(show).
  function toggleRow(input, label) {
    var row = input.closest(".form-row");
    var flag = input.type === "checkbox";
    var saved = { value: "", label: "" };
    function read() { return flag ? (input.checked ? "on" : "") : input.value; }
    function write(value) {
      if (flag) input.checked = value !== "";
      else input.value = value;
    }
    return function (show) {
      row.classList.toggle("hidden", !show);
      if (!show && read()) {
        saved = { value: read(), label: label ? label.innerHTML : "" };
        write("");
        if (label) label.innerHTML = "";
      } else if (show && !read() && saved.value) {
        write(saved.value);
        if (label) label.innerHTML = saved.label;
        // Отложенное возвращается один раз: то, что потом очистили руками, не вернётся само.
        saved = { value: "", label: "" };
      }
    };
  }

  // Пользователь: у аккаунта компании места нет, поле «Склад или магазин» показывается только
  // для входа склада или магазина. Окно выбора открывается с местами этого вида и этой компании.
  function initUserRole() {
    var role = $('select[name="role"]');
    var input = $("#id_location");
    if (!role || !input || !input.closest(".form-row")) return;
    var lookup = $("#lookup_id_location");
    var company = $("#id_company");
    var show = toggleRow(input, document.querySelector('[data-label-for="id_location"]'));
    function sync() {
      var place = role.value === "warehouse" || role.value === "store";
      show(place);
      setLookupFilters(lookup, { kind__exact: place ? role.value : "", company__id__exact: companyId(company) });
    }
    role.addEventListener("change", sync);
    if (company) company.addEventListener("change", sync);
    sync();
  }

  // Пользователь: менеджер бывает только у входа склада или магазина (он меняет остатки в
  // программе своего места), у аккаунта компании отметка скрыта и снята, как поле места.
  // Ошибку сервера под отметкой видно, пока роль не меняли: иначе она спряталась бы вместе со строкой.
  function initUserManager() {
    var role = $('select[name="role"]');
    var input = $("#id_is_manager");
    if (!role || !input || !input.closest(".form-row")) return;
    var keep = input.closest(".form-row").classList.contains("has-error");
    var show = toggleRow(input, null);
    function sync() { show(keep || role.value === "warehouse" || role.value === "store"); }
    role.addEventListener("change", function () {
      keep = false;
      sync();
    });
    sync();
  }

  // Склад или магазин: подключённые склады бывают только у магазина, у склада поле скрыто.
  // Окно выбора показывает склады той же компании, как выбор в кабинете.
  function initPlaceLinks() {
    var kind = $('select[name="kind"]');
    var source = $("#id_warehouses[data-dual]");
    if (!kind || !source || !source.omborSetGroup || !source.closest(".form-row")) return;
    var row = source.closest(".form-row");
    var company = $("#id_company");
    var empty = row.querySelector("[data-dual-empty]");
    function sync() {
      var store = kind.value === "store";
      var id = companyId(company);
      row.classList.toggle("hidden", !store);
      var visible = source.omborSetGroup(store && id !== "" ? id : null);
      if (empty) {
        empty.hidden = !store || visible > 0;
        empty.textContent = id === "" ? "Сначала выберите компанию." : "У этой компании пока нет складов: сначала добавьте склад.";
      }
    }
    kind.addEventListener("change", sync);
    if (company) { company.addEventListener("change", sync); company.addEventListener("input", sync); }
    sync();
  }

  // Товар: окно выбора категории показывает категории компании товара.
  function initProductCategory() {
    var lookup = $("#lookup_id_category");
    var company = $("#id_company");
    if (!lookup || !company) return;
    function sync() { setLookupFilters(lookup, { company__id__exact: companyId(company) }); }
    company.addEventListener("change", sync);
    sync();
  }

  // Строки inline: «Добавить ещё» клонирует пустую форму с новым номером.
  function initInlines() {
    $$("[data-inline]").forEach(function (group) {
      var prefix = group.getAttribute("data-inline");
      var total = $("[data-total]", group);
      var template = $("template[data-empty]", group);
      var rows = $("[data-rows]", group);
      var add = $("[data-add-row]", group);
      if (!total || !template || !rows || !add) return;
      add.addEventListener("click", function () {
        var index = parseInt(total.value, 10) || 0;
        var html = template.innerHTML.split(prefix + "-__prefix__-").join(prefix + "-" + index + "-");
        var body = document.createElement("tbody");
        body.innerHTML = html;
        var row = body.firstElementChild;
        if (row) {
          rows.appendChild(row);
          var input = $("input, select, textarea", row);
          if (input) input.focus();
        }
        total.value = String(index + 1);
      });
    });
  }

  // «Нет, отменить и вернуться к выбору».
  function initCancel() {
    $$(".cancel-link").forEach(function (link) {
      link.addEventListener("click", function (event) {
        if (window.history.length > 1) {
          event.preventDefault();
          window.history.back();
        }
      });
    });
  }

  document.addEventListener("DOMContentLoaded", function () {
    $$("[data-theme-toggle]").forEach(function (button) { button.addEventListener("click", cycleTheme); });
    initSidebar();
    initToasts();
    initActions();
    initFilters();
    initDatetime();
    initDual();
    initLookups();
    initUserRole();
    initUserManager();
    initPlaceLinks();
    initProductCategory();
    initInlines();
    initCancel();
    // Меню пользователя закрывается щелчком мимо него.
    document.addEventListener("click", function (event) {
      $$("details[data-menu][open]").forEach(function (menu) {
        if (!menu.contains(event.target)) menu.removeAttribute("open");
      });
    });
  });
})();
