-- Only the first initialization of an empty PostgreSQL volume runs this file.
\getenv password RSURE_DB_PASSWORD
CREATE ROLE rsure LOGIN PASSWORD :'password';
CREATE DATABASE rsure OWNER rsure;
