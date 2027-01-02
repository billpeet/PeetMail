CREATE TABLE `bridges` (
	`id` text PRIMARY KEY NOT NULL,
	`user_id` integer NOT NULL,
	`keys` text,
	`version` integer DEFAULT 0 NOT NULL,
	`created_at` text DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')) NOT NULL,
	FOREIGN KEY (`user_id`) REFERENCES `users`(`id`) ON UPDATE no action ON DELETE cascade
);
--> statement-breakpoint
CREATE INDEX `bridges_user` ON `bridges` (`user_id`);--> statement-breakpoint
CREATE TABLE `files` (
	`n` integer PRIMARY KEY AUTOINCREMENT NOT NULL,
	`id` text NOT NULL,
	`user_id` integer NOT NULL,
	`log` integer,
	`expires_at` integer,
	`gone` integer DEFAULT false NOT NULL,
	`created_at` text DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')) NOT NULL,
	FOREIGN KEY (`user_id`) REFERENCES `users`(`id`) ON UPDATE no action ON DELETE cascade,
	FOREIGN KEY (`log`) REFERENCES `logs`(`n`) ON UPDATE no action ON DELETE cascade
);
--> statement-breakpoint
CREATE UNIQUE INDEX `files_user_id` ON `files` (`user_id`,`id`);--> statement-breakpoint
CREATE INDEX `files_log` ON `files` (`log`);--> statement-breakpoint
CREATE INDEX `files_expires` ON `files` (`expires_at`);--> statement-breakpoint
CREATE TABLE `logs` (
	`n` integer PRIMARY KEY AUTOINCREMENT NOT NULL,
	`id` text NOT NULL,
	`user_id` integer NOT NULL,
	`bridge_id` text NOT NULL,
	`writer` text NOT NULL,
	`device_id` integer NOT NULL,
	`hello` text,
	`head` integer DEFAULT 0 NOT NULL,
	`created_at` text DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')) NOT NULL,
	FOREIGN KEY (`user_id`) REFERENCES `users`(`id`) ON UPDATE no action ON DELETE cascade,
	FOREIGN KEY (`bridge_id`) REFERENCES `bridges`(`id`) ON UPDATE no action ON DELETE cascade
);
--> statement-breakpoint
CREATE UNIQUE INDEX `logs_user_id` ON `logs` (`user_id`,`id`);--> statement-breakpoint
CREATE INDEX `logs_bridge` ON `logs` (`bridge_id`);--> statement-breakpoint
CREATE TABLE `pieces` (
	`file` integer NOT NULL,
	`n` integer NOT NULL,
	`data` blob NOT NULL,
	PRIMARY KEY(`file`, `n`),
	FOREIGN KEY (`file`) REFERENCES `files`(`n`) ON UPDATE no action ON DELETE cascade
);
--> statement-breakpoint
CREATE TABLE `records` (
	`log` integer NOT NULL,
	`seq` integer NOT NULL,
	`removed` integer DEFAULT false NOT NULL,
	`blob` text NOT NULL,
	`created_at` text DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')) NOT NULL,
	PRIMARY KEY(`log`, `seq`),
	FOREIGN KEY (`log`) REFERENCES `logs`(`n`) ON UPDATE no action ON DELETE cascade
);
--> statement-breakpoint
ALTER TABLE `devices` ADD `bridge_id` text REFERENCES bridges(id) ON DELETE cascade;--> statement-breakpoint
ALTER TABLE `devices` ADD `next_token_hash` text;--> statement-breakpoint
CREATE UNIQUE INDEX `devices_next_token_hash` ON `devices` (`next_token_hash`);