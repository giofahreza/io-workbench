    fn test_time(millis: i64) -> DateTime<Utc> {
        DateTime::from_timestamp_millis(1_800_000_000_000 + millis).unwrap()
    }

    fn schedule_storage(label: &str) -> (Storage, Schedule, PathBuf) {
        let (storage, root) = temporary_storage(label);
        for user in ["owner", "other"] {
            storage.create_user(user, user, "hash").expect("user");
        }
        let schedule = Schedule {
            id: "schedule-1".into(),
            user_id: "owner".into(),
            name: "Morning brief".into(),
            prompt: "Summarize".into(),
            project_path: "/tmp/project".into(),
            provider: "claude".into(),
            model: None,
            effort: Some("low".into()),
            days: 0b1111111,
            time_of_day: "08:00".into(),
            access: "read_only".into(),
            allowed_tools: vec!["mcp__a__b".into()],
            notify: "needed".into(),
            time_limit_minutes: 15,
            if_missed: "run".into(),
            enabled: true,
            next_run_at: Some(test_time(0)),
            created_at: test_time(-10),
            updated_at: test_time(-10),
        };
        storage.save_schedule(&schedule).expect("schedule");
        (storage, schedule, root)
    }

    fn test_notification(id: &str, user: &str, key: &str, millis: i64) -> InboxNotification {
        InboxNotification {
            id: id.into(),
            user_id: user.into(),
            source: "schedule".into(),
            source_id: Some("schedule-1".into()),
            run_id: None,
            key: key.into(),
            level: "needs_you".into(),
            title: "Morning brief".into(),
            summary: "2 need you".into(),
            body: "# Report".into(),
            created_at: test_time(millis),
            read_at: None,
        }
    }

    #[test]
    fn a_due_time_is_claimed_once_and_overlap_is_skipped() {
        let (storage, schedule, root) = schedule_storage("schedule-claim");
        assert_eq!(
            storage.get_schedule("owner", "schedule-1").unwrap(),
            Some(schedule.clone())
        );
        assert!(storage.due_schedules(test_time(-1)).unwrap().is_empty());
        let due = storage.due_schedules(test_time(0)).unwrap().remove(0);

        let run = storage
            .claim_due_run(&due, test_time(1000), test_time(0), None)
            .unwrap()
            .expect("first claim");
        assert_eq!(run.status, "waiting");
        // A second ticker holding the same snapshot must not run it again.
        assert!(
            storage
                .claim_due_run(&due, test_time(1000), test_time(0), None)
                .unwrap()
                .is_none()
        );
        assert!(
            storage
                .claim_manual_run("schedule-1", test_time(1))
                .unwrap()
                .is_none()
        );

        let due = storage.due_schedules(test_time(1000)).unwrap().remove(0);
        let overlap = storage
            .claim_due_run(&due, test_time(2000), test_time(1000), None)
            .unwrap()
            .unwrap();
        assert_eq!(overlap.status, "skipped");

        assert!(storage.start_schedule_run(&run.id, test_time(5)).unwrap());
        assert_eq!(storage.active_schedule_runs().unwrap().len(), 1);
        let finished = ScheduleRun {
            status: "blocked".into(),
            finished_at: Some(test_time(9)),
            output: Some("report".into()),
            blocked_tools: vec!["mcp__x__y".into()],
            cost_usd: Some(0.5),
            ..run.clone()
        };
        assert!(storage.finish_schedule_run(&finished).unwrap());
        assert!(!storage.finish_schedule_run(&finished).unwrap());
        let stored = storage.get_schedule_run(&run.id).unwrap().unwrap();
        assert_eq!(stored.blocked_tools, ["mcp__x__y"]);
        assert_eq!(stored.started_at, Some(test_time(5)));
        assert!(
            storage
                .claim_manual_run("schedule-1", test_time(10))
                .unwrap()
                .is_some()
        );
        assert_eq!(storage.list_schedule_runs("schedule-1", 10).unwrap().len(), 3);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn schedules_belong_to_one_user_and_take_their_runs_with_them() {
        let (storage, mut schedule, root) = schedule_storage("schedule-owner");
        assert!(storage.list_schedules("other").unwrap().is_empty());
        assert!(storage.get_schedule("other", "schedule-1").unwrap().is_none());
        assert!(!storage.delete_schedule("other", "schedule-1").unwrap());
        storage
            .allow_schedule_tool("other", "schedule-1", "mcp__c__d")
            .unwrap();
        schedule.user_id = "other".into();
        schedule.name = "Taken".into();
        storage.save_schedule(&schedule).unwrap();
        let stored = storage.get_schedule("owner", "schedule-1").unwrap().unwrap();
        assert_eq!(stored.name, "Morning brief");
        assert_eq!(stored.allowed_tools, ["mcp__a__b"]);

        for _ in 0..2 {
            storage
                .allow_schedule_tool("owner", "schedule-1", "mcp__c__d")
                .unwrap();
        }
        let stored = storage.get_schedule("owner", "schedule-1").unwrap().unwrap();
        assert_eq!(stored.allowed_tools, ["mcp__a__b", "mcp__c__d"]);

        let run = storage
            .claim_manual_run("schedule-1", test_time(0))
            .unwrap()
            .unwrap();
        storage
            .put_notification(&test_notification("n1", "owner", "schedule:schedule-1", 0))
            .unwrap();
        assert!(storage.delete_schedule("owner", "schedule-1").unwrap());
        assert!(storage.get_schedule_run(&run.id).unwrap().is_none());
        assert_eq!(storage.list_notifications("owner", 10).unwrap().len(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unread_notifications_with_the_same_key_are_replaced() {
        let (storage, _, root) = schedule_storage("notifications");
        storage.put_notification(&test_notification("n1", "owner", "a", 0)).unwrap();
        storage.put_notification(&test_notification("n2", "owner", "a", 1)).unwrap();
        storage.put_notification(&test_notification("n3", "owner", "b", 2)).unwrap();
        storage.put_notification(&test_notification("n4", "other", "a", 3)).unwrap();
        let ids = |user: &str| {
            storage
                .list_notifications(user, 10)
                .unwrap()
                .into_iter()
                .map(|item| item.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids("owner"), ["n3", "n2"]);

        assert_eq!(storage.mark_notifications_read("other", Some("n2")).unwrap(), 0);
        assert_eq!(storage.mark_notifications_read("owner", Some("n2")).unwrap(), 1);
        storage.put_notification(&test_notification("n5", "owner", "a", 4)).unwrap();
        assert_eq!(ids("owner"), ["n5", "n3", "n2"]);
        assert_eq!(storage.unread_notification_count("owner").unwrap(), 2);
        assert_eq!(storage.mark_notifications_read("owner", None).unwrap(), 2);
        assert_eq!(storage.unread_notification_count("other").unwrap(), 1);

        assert!(!storage.delete_notification("other", "n5").unwrap());
        assert!(storage.get_notification("other", "n5").unwrap().is_none());
        assert!(storage.delete_notification("owner", "n5").unwrap());
        storage.purge_schedule_history(test_time(2)).unwrap();
        assert_eq!(ids("owner"), ["n3"]);
        std::fs::remove_dir_all(root).unwrap();
    }
