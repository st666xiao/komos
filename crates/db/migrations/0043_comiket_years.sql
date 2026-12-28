-- Comiket 97 and earlier were dated four years too late (C97 is December 2019).
UPDATE rr_book_doujin SET event_sort = event_sort - 400
WHERE event_kind = 'comiket' AND event_num <= 97 AND event_sort IS NOT NULL;
