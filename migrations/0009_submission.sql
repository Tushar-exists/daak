-- Mail submitted over SMTP arrives as complete MIME; it is signed at first attempt like rendered mail.
alter table messages add column source bytea;
