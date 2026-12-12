-- Optional human-readable kind label for shared deliverables and sets (for example "Workbook",
-- "Deck", "PDF", "4 files"), used on link preview cards. Cleared when sharing stops.
alter table pages
  add column kind text check (char_length(kind) between 1 and 40);

alter table page_uploads
  add column kind text check (char_length(kind) between 1 and 40);
