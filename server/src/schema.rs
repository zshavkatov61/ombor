// @generated automatically by Diesel CLI.

diesel::table! {
    auth_group (id) {
        id -> Int4,
        #[max_length = 150]
        name -> Varchar,
    }
}

diesel::table! {
    auth_group_permissions (id) {
        id -> Int8,
        group_id -> Int4,
        permission_id -> Int4,
    }
}

diesel::table! {
    auth_permission (id) {
        id -> Int4,
        #[max_length = 255]
        name -> Varchar,
        content_type_id -> Int4,
        #[max_length = 100]
        codename -> Varchar,
    }
}

diesel::table! {
    catalog_barcode (id) {
        id -> Int8,
        #[max_length = 64]
        code -> Varchar,
        company_id -> Int8,
        product_id -> Int8,
    }
}

diesel::table! {
    catalog_category (id) {
        id -> Int8,
        #[max_length = 120]
        name -> Varchar,
        company_id -> Int8,
    }
}

diesel::table! {
    catalog_product (id) {
        id -> Int8,
        #[max_length = 250]
        name -> Varchar,
        #[max_length = 60]
        sku -> Varchar,
        #[max_length = 6]
        unit -> Varchar,
        sale_price -> Numeric,
        cost_price -> Numeric,
        min_stock -> Numeric,
        #[max_length = 17]
        mxik -> Varchar,
        #[max_length = 20]
        package_code -> Varchar,
        vat_percent -> Int2,
        is_marked -> Bool,
        is_active -> Bool,
        created_at -> Timestamptz,
        updated_at -> Timestamptz,
        category_id -> Nullable<Int8>,
        company_id -> Int8,
    }
}

diesel::table! {
    companies_company (id) {
        id -> Int8,
        #[max_length = 200]
        name -> Varchar,
        #[max_length = 14]
        tin -> Varchar,
        #[max_length = 30]
        phone -> Varchar,
        is_active -> Bool,
        created_at -> Timestamptz,
        is_approved -> Bool,
    }
}

diesel::table! {
    companies_device (id) {
        id -> Int8,
        uuid -> Uuid,
        #[max_length = 100]
        name -> Varchar,
        is_active -> Bool,
        #[max_length = 20]
        app_version -> Varchar,
        last_seen -> Nullable<Timestamptz>,
        created_at -> Timestamptz,
        location_id -> Int8,
    }
}

diesel::table! {
    companies_location (id) {
        id -> Int8,
        #[max_length = 10]
        kind -> Varchar,
        #[max_length = 200]
        name -> Varchar,
        #[max_length = 300]
        address -> Varchar,
        #[max_length = 30]
        phone -> Varchar,
        is_active -> Bool,
        created_at -> Timestamptz,
        company_id -> Int8,
    }
}

diesel::table! {
    companies_location_warehouses (id) {
        id -> Int8,
        from_location_id -> Int8,
        to_location_id -> Int8,
    }
}

diesel::table! {
    django_admin_log (id) {
        id -> Int4,
        action_time -> Timestamptz,
        object_id -> Nullable<Text>,
        #[max_length = 200]
        object_repr -> Varchar,
        action_flag -> Int2,
        change_message -> Text,
        content_type_id -> Nullable<Int4>,
        user_id -> Int8,
    }
}

diesel::table! {
    django_content_type (id) {
        id -> Int4,
        #[max_length = 100]
        app_label -> Varchar,
        #[max_length = 100]
        model -> Varchar,
    }
}

diesel::table! {
    django_migrations (id) {
        id -> Int8,
        #[max_length = 255]
        app -> Varchar,
        #[max_length = 255]
        name -> Varchar,
        applied -> Timestamptz,
    }
}

diesel::table! {
    django_session (session_key) {
        #[max_length = 40]
        session_key -> Varchar,
        session_data -> Text,
        expire_date -> Timestamptz,
    }
}

diesel::table! {
    releases_kassarelease (id) {
        id -> Int8,
        #[max_length = 20]
        version -> Varchar,
        #[max_length = 100]
        installer -> Varchar,
        signature -> Text,
        notes -> Text,
        is_published -> Bool,
        created_at -> Timestamptz,
        #[max_length = 10]
        app -> Varchar,
    }
}

diesel::table! {
    sales_sale (id) {
        id -> Int8,
        uuid -> Uuid,
        #[max_length = 6]
        kind -> Varchar,
        number -> Int4,
        total -> Numeric,
        discount -> Numeric,
        paid_cash -> Numeric,
        paid_card -> Numeric,
        sold_at -> Timestamptz,
        created_at -> Timestamptz,
        #[max_length = 30]
        fiscal_driver -> Varchar,
        #[max_length = 40]
        fiscal_terminal -> Varchar,
        #[max_length = 40]
        fiscal_number -> Varchar,
        #[max_length = 60]
        fiscal_sign -> Varchar,
        #[max_length = 500]
        fiscal_url -> Varchar,
        cashier_id -> Nullable<Int8>,
        origin_id -> Nullable<Int8>,
        store_id -> Int8,
        shift_id -> Int8,
    }
}

diesel::table! {
    sales_saleitem (id) {
        id -> Int8,
        #[max_length = 250]
        name -> Varchar,
        qty -> Numeric,
        price -> Numeric,
        total -> Numeric,
        cost -> Numeric,
        #[max_length = 200]
        mark_code -> Varchar,
        product_id -> Int8,
        sale_id -> Int8,
    }
}

diesel::table! {
    sales_shift (id) {
        id -> Int8,
        uuid -> Uuid,
        number -> Int4,
        opened_at -> Timestamptz,
        closed_at -> Nullable<Timestamptz>,
        opening_cash -> Numeric,
        closing_cash -> Nullable<Numeric>,
        cashier_id -> Nullable<Int8>,
        device_id -> Int8,
        store_id -> Int8,
    }
}

diesel::table! {
    stock_adjustment (id) {
        id -> Int8,
        number -> Int4,
        #[max_length = 10]
        kind -> Varchar,
        #[max_length = 300]
        reason -> Varchar,
        created_at -> Timestamptz,
        company_id -> Int8,
        created_by_id -> Nullable<Int8>,
        location_id -> Int8,
        uuid -> Nullable<Uuid>,
        approved_by_id -> Nullable<Int8>,
    }
}

diesel::table! {
    stock_adjustmentitem (id) {
        id -> Int8,
        before -> Numeric,
        delta -> Numeric,
        adjustment_id -> Int8,
        product_id -> Int8,
    }
}

diesel::table! {
    stock_counter (id) {
        id -> Int8,
        #[max_length = 20]
        name -> Varchar,
        value -> Int4,
        company_id -> Int8,
    }
}

diesel::table! {
    stock_minimum (id) {
        id -> Int8,
        qty -> Numeric,
        updated_at -> Timestamptz,
        location_id -> Int8,
        product_id -> Int8,
    }
}

diesel::table! {
    stock_movement (id) {
        id -> Int8,
        #[max_length = 15]
        kind -> Varchar,
        delta -> Numeric,
        balance -> Numeric,
        doc_id -> Nullable<Int8>,
        happened_at -> Timestamptz,
        created_at -> Timestamptz,
        location_id -> Int8,
        product_id -> Int8,
        user_id -> Nullable<Int8>,
    }
}

diesel::table! {
    stock_receipt (id) {
        id -> Int8,
        number -> Int4,
        #[max_length = 300]
        comment -> Varchar,
        created_at -> Timestamptz,
        canceled_at -> Nullable<Timestamptz>,
        company_id -> Int8,
        created_by_id -> Nullable<Int8>,
        warehouse_id -> Int8,
        supplier_id -> Nullable<Int8>,
        uuid -> Nullable<Uuid>,
    }
}

diesel::table! {
    stock_receiptitem (id) {
        id -> Int8,
        qty -> Numeric,
        cost -> Numeric,
        product_id -> Int8,
        receipt_id -> Int8,
    }
}

diesel::table! {
    stock_stock (id) {
        id -> Int8,
        qty -> Numeric,
        updated_at -> Timestamptz,
        location_id -> Int8,
        product_id -> Int8,
    }
}

diesel::table! {
    stock_supplier (id) {
        id -> Int8,
        #[max_length = 200]
        name -> Varchar,
        #[max_length = 30]
        phone -> Varchar,
        company_id -> Int8,
    }
}

diesel::table! {
    stock_transfer (id) {
        id -> Int8,
        number -> Int4,
        uuid -> Nullable<Uuid>,
        #[max_length = 10]
        status -> Varchar,
        #[max_length = 300]
        comment -> Varchar,
        #[max_length = 300]
        reject_reason -> Varchar,
        created_at -> Timestamptz,
        shipped_at -> Nullable<Timestamptz>,
        received_at -> Nullable<Timestamptz>,
        updated_at -> Timestamptz,
        company_id -> Int8,
        created_by_id -> Nullable<Int8>,
        received_by_id -> Nullable<Int8>,
        shipped_by_id -> Nullable<Int8>,
        source_id -> Int8,
        target_id -> Int8,
        #[max_length = 300]
        receive_note -> Varchar,
    }
}

diesel::table! {
    stock_transferitem (id) {
        id -> Int8,
        requested_qty -> Nullable<Numeric>,
        shipped_qty -> Nullable<Numeric>,
        received_qty -> Nullable<Numeric>,
        product_id -> Int8,
        transfer_id -> Int8,
        #[max_length = 10]
        problem -> Varchar,
        #[max_length = 300]
        note -> Varchar,
        #[max_length = 10]
        settled -> Varchar,
        settled_at -> Nullable<Timestamptz>,
        settled_by_id -> Nullable<Int8>,
    }
}

diesel::table! {
    users_devicetoken (id) {
        id -> Int8,
        #[max_length = 64]
        token_hash -> Varchar,
        created_at -> Timestamptz,
        last_seen -> Nullable<Timestamptz>,
        ip -> Nullable<Inet>,
        device_id -> Int8,
        user_id -> Int8,
    }
}

diesel::table! {
    users_user (id) {
        id -> Int8,
        #[max_length = 128]
        password -> Varchar,
        last_login -> Nullable<Timestamptz>,
        is_superuser -> Bool,
        uid -> Uuid,
        #[max_length = 150]
        username -> Varchar,
        #[max_length = 150]
        name -> Varchar,
        date_of_birth -> Nullable<Date>,
        #[max_length = 6]
        gender -> Varchar,
        #[max_length = 500]
        picture -> Nullable<Varchar>,
        is_staff -> Bool,
        is_active -> Bool,
        date_joined -> Timestamptz,
        company_id -> Nullable<Int8>,
        location_id -> Nullable<Int8>,
        #[max_length = 10]
        role -> Varchar,
        is_manager -> Bool,
        #[max_length = 10]
        language -> Varchar,
    }
}

diesel::table! {
    users_user_groups (id) {
        id -> Int8,
        user_id -> Int8,
        group_id -> Int4,
    }
}

diesel::table! {
    users_user_user_permissions (id) {
        id -> Int8,
        user_id -> Int8,
        permission_id -> Int4,
    }
}

diesel::table! {
    users_useremail (id) {
        id -> Int8,
        uid -> Uuid,
        created_at -> Timestamptz,
        updated_at -> Timestamptz,
        #[max_length = 254]
        email -> Varchar,
        is_verified -> Bool,
        user_id -> Int8,
    }
}

diesel::table! {
    users_websession (id) {
        id -> Int8,
        ip -> Nullable<Inet>,
        #[max_length = 300]
        user_agent -> Varchar,
        created_at -> Timestamptz,
        last_seen -> Timestamptz,
        #[max_length = 40]
        session_id -> Varchar,
        user_id -> Int8,
    }
}

diesel::joinable!(auth_group_permissions -> auth_group (group_id));
diesel::joinable!(auth_group_permissions -> auth_permission (permission_id));
diesel::joinable!(auth_permission -> django_content_type (content_type_id));
diesel::joinable!(catalog_barcode -> catalog_product (product_id));
diesel::joinable!(catalog_barcode -> companies_company (company_id));
diesel::joinable!(catalog_category -> companies_company (company_id));
diesel::joinable!(catalog_product -> catalog_category (category_id));
diesel::joinable!(catalog_product -> companies_company (company_id));
diesel::joinable!(companies_device -> companies_location (location_id));
diesel::joinable!(companies_location -> companies_company (company_id));
diesel::joinable!(django_admin_log -> django_content_type (content_type_id));
diesel::joinable!(django_admin_log -> users_user (user_id));
diesel::joinable!(sales_sale -> companies_location (store_id));
diesel::joinable!(sales_sale -> sales_shift (shift_id));
diesel::joinable!(sales_sale -> users_user (cashier_id));
diesel::joinable!(sales_saleitem -> catalog_product (product_id));
diesel::joinable!(sales_saleitem -> sales_sale (sale_id));
diesel::joinable!(sales_shift -> companies_device (device_id));
diesel::joinable!(sales_shift -> companies_location (store_id));
diesel::joinable!(sales_shift -> users_user (cashier_id));
diesel::joinable!(stock_adjustment -> companies_company (company_id));
diesel::joinable!(stock_adjustment -> companies_location (location_id));
// У stock_adjustment теперь два ключа на users_user (created_by_id, approved_by_id), и Diesel CLI
// такую связь не выводит; прежняя связь по created_by_id оставлена, чтобы join не поменял смысл.
diesel::joinable!(stock_adjustment -> users_user (created_by_id));
diesel::joinable!(stock_adjustmentitem -> catalog_product (product_id));
diesel::joinable!(stock_adjustmentitem -> stock_adjustment (adjustment_id));
diesel::joinable!(stock_counter -> companies_company (company_id));
diesel::joinable!(stock_minimum -> catalog_product (product_id));
diesel::joinable!(stock_minimum -> companies_location (location_id));
diesel::joinable!(stock_movement -> catalog_product (product_id));
diesel::joinable!(stock_movement -> companies_location (location_id));
diesel::joinable!(stock_movement -> users_user (user_id));
diesel::joinable!(stock_receipt -> companies_company (company_id));
diesel::joinable!(stock_receipt -> companies_location (warehouse_id));
diesel::joinable!(stock_receipt -> stock_supplier (supplier_id));
diesel::joinable!(stock_receipt -> users_user (created_by_id));
diesel::joinable!(stock_receiptitem -> catalog_product (product_id));
diesel::joinable!(stock_receiptitem -> stock_receipt (receipt_id));
diesel::joinable!(stock_stock -> catalog_product (product_id));
diesel::joinable!(stock_stock -> companies_location (location_id));
diesel::joinable!(stock_supplier -> companies_company (company_id));
diesel::joinable!(stock_transfer -> companies_company (company_id));
diesel::joinable!(stock_transferitem -> catalog_product (product_id));
diesel::joinable!(stock_transferitem -> stock_transfer (transfer_id));
diesel::joinable!(stock_transferitem -> users_user (settled_by_id));
diesel::joinable!(users_devicetoken -> companies_device (device_id));
diesel::joinable!(users_devicetoken -> users_user (user_id));
diesel::joinable!(users_user -> companies_company (company_id));
diesel::joinable!(users_user -> companies_location (location_id));
diesel::joinable!(users_user_groups -> auth_group (group_id));
diesel::joinable!(users_user_groups -> users_user (user_id));
diesel::joinable!(users_user_user_permissions -> auth_permission (permission_id));
diesel::joinable!(users_user_user_permissions -> users_user (user_id));
diesel::joinable!(users_useremail -> users_user (user_id));
diesel::joinable!(users_websession -> django_session (session_id));
diesel::joinable!(users_websession -> users_user (user_id));

diesel::allow_tables_to_appear_in_same_query!(
    auth_group,
    auth_group_permissions,
    auth_permission,
    catalog_barcode,
    catalog_category,
    catalog_product,
    companies_company,
    companies_device,
    companies_location,
    companies_location_warehouses,
    django_admin_log,
    django_content_type,
    django_migrations,
    django_session,
    releases_kassarelease,
    sales_sale,
    sales_saleitem,
    sales_shift,
    stock_adjustment,
    stock_adjustmentitem,
    stock_counter,
    stock_minimum,
    stock_movement,
    stock_receipt,
    stock_receiptitem,
    stock_stock,
    stock_supplier,
    stock_transfer,
    stock_transferitem,
    users_devicetoken,
    users_user,
    users_user_groups,
    users_user_user_permissions,
    users_useremail,
    users_websession,
);
