-- AI WhatsApp (mesin ChatGerCep) diberi tahu apa yang dibeli tiap customer dan pesan otomatis mana yang sudah ia terima, supaya "cara pakainya
-- gimana" atau "yang ini kak" langsung terjawab. Tabel ini antrean nomor yang datanya berubah; src/buyers.rs mengirim lalu mengosongkannya.
create table ai_changes (
    phone_key text primary key,
    at timestamptz not null default clock_timestamp()
);
create function ai_changed(keys text[]) returns void language sql as $$
    insert into ai_changes (phone_key) select distinct k from unnest(keys) k where k is not null order by k on conflict (phone_key) do update set at = clock_timestamp();
    select pg_notify('ai_changes', '');
$$;

-- Dipanggil trigger pesanan (0001): setiap pesanan yang masuk, berubah, atau dihapus.
create or replace function refresh_customers(ids bigint[]) returns void language plpgsql as $$
begin
    -- Kunci dulu (urut id), baru hitung: dua impor bersamaan tidak saling menimpa hitungan.
    perform 1 from customers where id = any(ids) order by id for update;
    update customers c set orders_count = s.n, total_spent = s.total, first_order_at = s.first_at, last_order_at = s.last_at
    from (
        select i.id, count(o.id)::int as n, coalesce(sum(o.total), 0)::bigint as total, min(o.ordered_at) as first_at, max(o.ordered_at) as last_at
        from (select distinct unnest(ids) as id) i left join orders o on o.customer_id = i.id and not o.cancelled group by i.id
    ) s where c.id = s.id;
    perform ai_changed(array(select phone_key from customers where id = any(ids)));
end $$;

create function customers_gone() returns trigger language plpgsql as $$
begin
    perform ai_changed(array(select phone_key from lama));
    return null;
end $$;
create trigger customers_del after delete on customers referencing old table as lama for each statement execute function customers_gone();

create function wa_message_sent() returns trigger language plpgsql as $$
begin
    perform ai_changed(array(select phone_key from customers where id = new.customer_id));
    return null;
end $$;
create trigger wa_messages_sent_ins after insert on wa_messages for each row when (new.sent_at is not null) execute function wa_message_sent();
create trigger wa_messages_sent_upd after update of sent_at, external_id, body on wa_messages for each row
    when ((new.sent_at, new.external_id, new.body) is distinct from (old.sent_at, old.external_id, old.body)) execute function wa_message_sent();

-- Yang sudah ada sekarang dikirim sekali saat server menyala.
insert into ai_changes (phone_key) select phone_key from customers where orders_count > 0 or exists (select 1 from wa_messages w where w.customer_id = customers.id and w.sent_at is not null);
