#![allow(clippy::expect_used, clippy::unwrap_used)]

mod common;

use common::rig::{refusals, rig, updates, Rig};
use xade_core::{
    Effort, MemoryRejectReason, MemoryScope, MultiMemberSpec, MultiSession, MultiSessionId,
    ProviderId, SavedTeam, SavedTeamMember, Session, SessionId, SessionOrigin, TeamId, TeamSetup,
    TeamStyle, UsageTotals,
};
use xade_runtime::{AppEvent, AppEventKind, ManagerCmd, TeamStore};
use xade_store::WriteOp;

const TEAM_SAVE: &str = "<memory key=\"lead\" scope=\"team\" mode=\"save\">opus leads</memory>";

fn roster(name: &str) -> SavedTeam {
    SavedTeam {
        id: TeamId::new(),
        name: name.into(),
        members: ["a", "b"]
            .map(|m| SavedTeamMember {
                provider_id: ProviderId::Claude,
                model_id: m.into(),
                effort: Effort::Default,
                name: String::new(),
                lead: false,
                role: String::new(),
            })
            .to_vec(),
        style: None,
        builders_use_worktrees: false,
        bare_handles: true,
    }
}

impl Rig {
    fn store(&self) -> TeamStore {
        TeamStore::beside(self.memory.clone())
    }

    async fn event(&mut self, wanted: fn(&AppEventKind) -> bool) -> AppEvent {
        self.h.until(5, |e| wanted(&e.kind)).await.pop().unwrap()
    }

    /// Saves a team the way the window does, with `instructions`.
    async fn saved(&mut self, name: &str, instructions: &str) -> SavedTeam {
        let team = roster(name);
        self.h.tx.send(ManagerCmd::SaveTeam(team.clone())).unwrap();
        self.event(|k| matches!(k, AppEventKind::TeamSaved(_)))
            .await;
        self.store()
            .write_instructions(team.id, instructions, None)
            .unwrap();
        team
    }

    async fn save_team(&mut self, team: SavedTeam) -> SavedTeam {
        self.h.tx.send(ManagerCmd::SaveTeam(team)).unwrap();
        let ev = self
            .event(|k| matches!(k, AppEventKind::TeamSaved(_)))
            .await;
        let AppEventKind::TeamSaved(saved) = ev.kind else {
            unreachable!()
        };
        saved
    }
}

#[tokio::test]
async fn a_saved_teams_first_prompt_leads_with_its_instructions() {
    let mut rig = rig().await;
    let team = rig.saved("QA", "@a leads.").await;
    rig.h
        .tx
        .send(ManagerCmd::SetPreamble(Some("[Xade Rich Output]".into())))
        .unwrap();
    std::fs::create_dir_all(&rig.memory).unwrap();
    std::fs::write(
        rig.memory
            .join(xade_core::team::team_memory_filename("QA", team.id)),
        "- style: be terse\n",
    )
    .unwrap();

    let (multi, ids) = rig.team_of(&["a", "b"], Some(team.id)).await;
    rig.send_team(multi, "@a: go");
    rig.idle(ids[0]).await;
    let prompt = rig.script.prompts_for("a")[0].clone();
    let at = |what: &str| {
        prompt
            .find(what)
            .unwrap_or_else(|| panic!("no {what} in {prompt}"))
    };
    assert_eq!(at("[Team Session Instructions]"), 0);
    assert!(at("[Team Session Instructions]") < at("[Xade Rich Output]"));
    assert!(
        at("[Xade Rich Output]") < at("[Team Instructions]\n@a leads.\n[End Team Instructions]")
    );
    assert!(at("[Team Instructions]\n@a leads.\n[End Team Instructions]") < at("You are @a"));
    assert!(at("You are @a") < at("[Xade Memory]"));
    assert!(prompt.contains("Team:\n- style: be terse\n"), "{prompt}");
    assert!(prompt.contains("workspace|global|team"));
    assert!(prompt.ends_with("go"));

    // Once only, whatever changes meanwhile.
    rig.store()
        .write_instructions(team.id, "new rules", None)
        .unwrap();
    rig.send_team(multi, "@a: more");
    rig.idle(ids[0]).await;
    assert_eq!(rig.script.prompts_for("a")[1], "more");
}

#[tokio::test]
async fn each_member_gets_the_common_block_and_only_its_own() {
    let mut rig = rig().await;
    rig.h.tx.send(ManagerCmd::SetMemoryEnabled(false)).unwrap();
    let raw = "All: be brief.\n\n[@A]\nOnly a.\n\n[@c]\nNobody here.";
    let team = rig.saved("QA", raw).await;
    let (multi, ids) = rig.team_of(&["a", "b"], Some(team.id)).await;
    rig.send_team(multi, "@a: go");
    rig.idle(ids[0]).await;
    rig.send_team(multi, "@b: go");
    rig.idle(ids[1]).await;
    let first = |m: &str| rig.script.prompts_for(m)[0].clone();
    assert!(
        first("a").starts_with("[Team Session Instructions]\nTeam roster:\n"),
        "{}",
        first("a")
    );
    assert!(first("a")
        .contains("[Team Instructions]\nAll: be brief.\n[End Team Instructions]\n\nYou are @a"));
    assert!(first("a").contains("You are @a"));
    assert!(
        first("a").find("You are @a").unwrap()
            < first("a").find("Only for you (@a):\nOnly a.").unwrap()
    );
    // A member without a block of its own gets the common part only.
    assert!(
        first("b").starts_with("[Team Session Instructions]\nTeam roster:\n"),
        "{}",
        first("b")
    );
    assert!(first("b").contains("[Team Instructions]\nAll: be brief.\n[End Team Instructions]"));
    assert!(!first("a").contains("Nobody") && !first("b").contains("Only a"));
}

#[tokio::test]
async fn a_roster_and_its_instructions_are_saved_all_or_nothing() {
    let mut rig = rig().await;
    let team = rig.saved("QA", "[@a]\nLead.").await;
    let (_, hash) = rig.store().read_instructions(team.id).unwrap();
    let mut renamed = team.clone();
    renamed.members[0].name = "lead".into();
    for (expected_hash, saved) in [(Some(hash ^ 1), false), (Some(hash), true)] {
        rig.h
            .tx
            .send(ManagerCmd::SaveTeamWithInstructions {
                team: renamed.clone(),
                text: "[@lead]\nLead.".into(),
                expected_hash,
            })
            .unwrap();
        let ev = rig
            .event(|k| {
                matches!(
                    k,
                    AppEventKind::TeamInstructionsSaved { .. }
                        | AppEventKind::TeamInstructionsConflict { .. }
                )
            })
            .await;
        assert_eq!(
            matches!(ev.kind, AppEventKind::TeamInstructionsSaved { .. }),
            saved
        );
        let (text, _) = rig.store().read_instructions(team.id).unwrap();
        let roster = rig.store().get(team.id).unwrap().unwrap();
        if saved {
            assert_eq!((text.as_str(), roster), ("[@lead]\nLead.", renamed.clone()));
        } else {
            assert_eq!((text.as_str(), roster), ("[@a]\nLead.", team.clone()));
        }
    }
}

#[tokio::test]
async fn instructions_are_sent_with_shared_memory_off() {
    let mut rig = rig().await;
    let team = rig.saved("QA", "be careful").await;
    rig.h.tx.send(ManagerCmd::SetMemoryEnabled(false)).unwrap();
    let (multi, ids) = rig.team_of(&["a"], Some(team.id)).await;
    rig.send_team(multi, "go");
    rig.idle(ids[0]).await;
    let prompt = &rig.script.prompts_for("a")[0];
    assert!(prompt.starts_with("[Team Session Instructions]"));
    assert!(prompt.contains("[Team Instructions]\nbe careful"));
    assert!(!prompt.contains("[Xade Memory]"), "{prompt}");
}

#[tokio::test]
async fn team_memory_is_only_proposed_by_models_and_typed_by_the_user() {
    let mut rig = rig().await;
    let team = rig.saved("QA", "").await;
    rig.script.say("a", &[TEAM_SAVE]);
    let (multi, ids) = rig.team_of(&["a"], Some(team.id)).await;
    rig.send_team(multi, "remember who leads");
    let seen = rig.idle(ids[0]).await;
    assert!(updates(&seen).is_empty());
    assert!(!rig.script.prompts_for("a")[0].contains("[Team Instructions]"));

    rig.send_team(multi, "/remember -t review: two passes");
    let ev = rig.memory_event().await;
    assert!(matches!(&ev.kind, AppEventKind::MemoryUpdated(u)
        if u.scope == MemoryScope::Team && u.team_id == Some(team.id) && u.workspace_id.is_none()));
    rig.send_team(multi, "/forget -t review");
    let ev = rig.memory_event().await;
    assert!(matches!(&ev.kind, AppEventKind::MemoryUpdated(u) if u.content.is_none()));
    assert_eq!(rig.script.prompts_for("a").len(), 1);
}

#[tokio::test]
async fn a_one_off_team_has_team_memory_once_saved() {
    let mut rig = rig().await;
    let (multi, ids) = rig.team(&["a", "b"]).await;
    rig.send_team(multi, "@a: hi");
    rig.idle(ids[0]).await;
    rig.send_team(multi, "/remember -t k: v");
    let ev = rig.memory_event().await;
    assert_eq!(refusals(&[ev])[0].reason, MemoryRejectReason::NotASavedTeam);

    let team = rig.saved("Fresh", "rules").await;
    rig.h
        .tx
        .send(ManagerCmd::LinkMultiTeam {
            multi_id: multi,
            team_id: team.id,
        })
        .unwrap();
    rig.event(|k| matches!(k, AppEventKind::MultiTeamLinked { .. }))
        .await;
    rig.send_team(multi, "/remember -t k: v");
    let ev = rig.memory_event().await;
    assert!(matches!(&ev.kind, AppEventKind::MemoryUpdated(u) if u.changed));
    // The member already talking hears nothing; the one that starts now gets it all.
    rig.send_team(multi, "@a: again");
    rig.idle(ids[0]).await;
    assert_eq!(rig.script.prompts_for("a")[1], "again");
    rig.send_team(multi, "@b: start");
    rig.idle(ids[1]).await;
    let first = &rig.script.prompts_for("b")[0];
    assert!(first.starts_with("[Team Session Instructions]"), "{first}");
    assert!(first.contains("Team:\n- k: v\n"));
    let instructions = first
        .find("[Team Instructions]\nrules\n[End Team Instructions]")
        .unwrap_or_else(|| panic!("{first}"));
    assert!(first.find("[Team Session Instructions]").unwrap() < instructions);
    assert!(instructions < first.find("[Xade Memory]").unwrap());
    xade_runtime::flush(&rig.h.writer).await;
    let stored = rig.h.reader.load_multi_session(multi).await.unwrap();
    assert_eq!(stored.multi.team_id, Some(team.id));
}

#[tokio::test]
async fn copies_take_everything_and_a_deleted_team_leaves_its_chats() {
    let mut rig = rig().await;
    let team = rig.saved("QA", "rules").await;
    let (multi, ids) = rig.team_of(&["a"], Some(team.id)).await;
    rig.send_team(multi, "/remember -t k: v");
    rig.memory_event().await;

    rig.h
        .tx
        .send(ManagerCmd::CopyTeam {
            source_id: team.id,
            members_override: None,
        })
        .unwrap();
    let ev = rig
        .event(|k| matches!(k, AppEventKind::TeamCopied(_)))
        .await;
    let AppEventKind::TeamCopied(copy) = ev.kind else {
        unreachable!()
    };
    rig.h.tx.send(ManagerCmd::ReadTeamDetail(copy.id)).unwrap();
    let ev = rig
        .event(|k| matches!(k, AppEventKind::TeamDetailLoaded { .. }))
        .await;
    let AppEventKind::TeamDetailLoaded {
        instructions,
        instructions_hash,
        memory,
        ..
    } = ev.kind
    else {
        unreachable!()
    };
    assert_eq!(instructions.as_str(), "rules");
    assert!(memory.contains("- k: v"), "{memory}");

    rig.store()
        .write_instructions(copy.id, "outside", None)
        .unwrap();
    for (expected_hash, conflict) in [(Some(instructions_hash), true), (None, false)] {
        rig.h
            .tx
            .send(ManagerCmd::WriteTeamInstructions {
                team_id: copy.id,
                text: "mine".into(),
                expected_hash,
            })
            .unwrap();
        let ev = rig
            .event(|k| {
                matches!(
                    k,
                    AppEventKind::TeamInstructionsSaved { .. }
                        | AppEventKind::TeamInstructionsConflict { .. }
                )
            })
            .await;
        assert_eq!(
            matches!(ev.kind, AppEventKind::TeamInstructionsConflict { .. }),
            conflict
        );
    }

    rig.h.tx.send(ManagerCmd::DeleteTeam(team.id)).unwrap();
    rig.event(|k| matches!(k, AppEventKind::TeamDeleted(_)))
        .await;
    // The open chat is a one-off now: no instructions, no team memory.
    rig.send_team(multi, "/remember -t k: w");
    let ev = rig.memory_event().await;
    assert_eq!(refusals(&[ev])[0].reason, MemoryRejectReason::NotASavedTeam);
    rig.send_team(multi, "go");
    rig.idle(ids[0]).await;
    let prompt = &rig.script.prompts_for("a")[0];
    assert!(!prompt.contains("[Team Instructions]") && !prompt.contains("Team:\n"));
    // And it reopens as one.
    rig.h
        .tx
        .send(ManagerCmd::CloseMulti { multi_id: multi })
        .unwrap();
    rig.h
        .tx
        .send(ManagerCmd::OpenMulti { multi_id: multi })
        .unwrap();
    rig.event(|k| matches!(k, AppEventKind::MultiOpened { .. }))
        .await;
    assert_eq!(rig.store().list().unwrap(), [copy]);
}

#[tokio::test]
async fn rename_keeps_instructions_path_and_unknown_team_id_falls_back_to_ephemeral() {
    let mut rig = rig().await;
    let store = rig.store();
    let mut team = SavedTeam {
        id: TeamId::new(),
        name: "Alpha".into(),
        members: vec![SavedTeamMember {
            provider_id: ProviderId::Claude,
            model_id: "a".into(),
            effort: Effort::Default,
            name: String::new(),
            lead: false,
            role: String::new(),
        }],
        style: None,
        builders_use_worktrees: false,
        bare_handles: true,
    };
    store.save(&team).unwrap();
    let path_before = store.ensure_instructions(team.id).unwrap();
    team.name = "Beta".into();
    store.save(&team).unwrap();
    let path_after = store.ensure_instructions(team.id).unwrap();
    assert_eq!(path_before, path_after);

    // Creating a multi-session with a non-existent team_id (e.g. after a failed SaveTeam)
    // must persist `team_id: None`, not a dangling id.
    let (multi, _) = rig.team_of(&["a"], Some(TeamId::new())).await;
    xade_runtime::flush(&rig.h.writer).await;
    let loaded = rig.h.reader.load_multi_session(multi).await.unwrap();
    assert_eq!(loaded.multi.team_id, None);
}

#[tokio::test]
async fn open_chat_keeps_roles_when_saved_team_is_edited_or_deleted() {
    let mut rig = rig().await;
    let mut team = roster("Roles");
    team.members.push(SavedTeamMember {
        provider_id: ProviderId::Claude,
        model_id: "c".into(),
        effort: Effort::Default,
        name: String::new(),
        lead: false,
        role: String::new(),
    });
    team.members[0].role = "  lead ".into();
    team.members[1].role = "LEAD".into();
    team.members[2].role = "builder".into();
    rig.h.tx.send(ManagerCmd::SaveTeam(team.clone())).unwrap();
    let ev = rig.event(|k| matches!(k, AppEventKind::TeamSaved(_))).await;
    let AppEventKind::TeamSaved(saved) = ev.kind else {
        unreachable!()
    };
    assert_eq!(saved.members[0].role, "Lead");
    assert_eq!(saved.members[1].role, "");
    assert_eq!(saved.members[2].role, "Builder");

    let (multi, ids) = rig.team_of(&["a", "b", "c"], Some(team.id)).await;
    let expected_roles = vec![
        xade_core::MemberRole {
            handle: "a".into(),
            role: "Lead".into(),
        },
        xade_core::MemberRole {
            handle: "c".into(),
            role: "Builder".into(),
        },
    ];
    xade_runtime::flush(&rig.h.writer).await;
    let loaded = rig.h.reader.load_multi_session(multi).await.unwrap();
    assert_eq!(loaded.multi.roles, expected_roles);

    // Editing and deleting the saved team changes nothing in the open chat.
    let mut edited = team.clone();
    edited.members[0].role = "Reviewer".into();
    edited.members[1].role = "Lead".into();
    rig.h.tx.send(ManagerCmd::SaveTeam(edited)).unwrap();
    rig.event(|k| matches!(k, AppEventKind::TeamSaved(_))).await;
    rig.h.tx.send(ManagerCmd::DeleteTeam(team.id)).unwrap();
    rig.event(|k| matches!(k, AppEventKind::TeamDeleted(_)))
        .await;

    rig.script.say("b", &["<broadcast>hello lead</broadcast>"]);
    rig.send_team(multi, "@b: go");
    rig.idle(ids[1]).await;
    let b_prompt = rig.script.prompts_for("b")[0].clone();
    assert!(
        b_prompt.contains("2. This team has a Lead: @a."),
        "{b_prompt}"
    );
    assert!(b_prompt.contains("- @a: Lead."), "{b_prompt}");
    assert!(b_prompt.contains("- @c: Builder."), "{b_prompt}");
    assert!(!b_prompt.contains("Reviewer"), "{b_prompt}");
    rig.idle(ids[0]).await;
    let a_prompt = rig.script.prompts_for("a")[0].clone();
    assert!(a_prompt.contains("hello lead"), "{a_prompt}");
    assert_eq!(
        rig.h
            .reader
            .load_multi_session(multi)
            .await
            .unwrap()
            .multi
            .roles,
        expected_roles
    );
}

#[tokio::test]
async fn lead_star_without_a_role_keeps_whole_team_broadcasts() {
    let mut rig = rig().await;
    let mut team = roster("Star");
    team.members[0].lead = true;
    rig.h.tx.send(ManagerCmd::SaveTeam(team.clone())).unwrap();
    rig.event(|k| matches!(k, AppEventKind::TeamSaved(_))).await;
    let (multi, ids) = rig.team_of(&["a", "b"], Some(team.id)).await;
    rig.script.say("a", &["<broadcast>to everyone</broadcast>"]);
    rig.send_team(multi, "@a: go");
    rig.idle(ids[0]).await;
    rig.idle(ids[1]).await;
    let a_prompt = rig.script.prompts_for("a")[0].clone();
    assert!(!a_prompt.contains("This team has a Lead"), "{a_prompt}");
    assert!(!a_prompt.contains("[Team Roles]"), "{a_prompt}");
    let b_prompt = rig.script.prompts_for("b")[0].clone();
    assert!(
        b_prompt.contains("Broadcast from @a (whole team):\nto everyone"),
        "{b_prompt}"
    );
    xade_runtime::flush(&rig.h.writer).await;
    let loaded = rig.h.reader.load_multi_session(multi).await.unwrap();
    assert!(loaded.multi.roles.is_empty());
    assert!(loaded.team_messages.iter().any(|m| matches!(
        &m.kind,
        xade_core::TeamMessageKind::Broadcast { targets, .. } if targets.is_empty()
    )));
}

#[tokio::test]
async fn closing_and_reopening_keeps_roles_preamble_and_routing() {
    let mut rig = rig().await;
    let mut team = roster("Reopen");
    team.members[0].role = "Lead".into();
    team.members[1].role = "Builder".into();
    rig.h.tx.send(ManagerCmd::SaveTeam(team.clone())).unwrap();
    rig.event(|k| matches!(k, AppEventKind::TeamSaved(_))).await;
    let (multi, ids) = rig.team_of(&["a", "b"], Some(team.id)).await;
    rig.h
        .tx
        .send(ManagerCmd::CloseMulti { multi_id: multi })
        .unwrap();
    rig.event(|k| matches!(k, AppEventKind::MultiClosed { .. }))
        .await;
    rig.h
        .tx
        .send(ManagerCmd::OpenMulti { multi_id: multi })
        .unwrap();
    rig.event(|k| matches!(k, AppEventKind::MultiOpened { .. }))
        .await;
    rig.idle(ids[0]).await;
    rig.idle(ids[1]).await;

    rig.script
        .say("b", &[r##"<broadcast to="@a">after reopen</broadcast>"##]);
    rig.send_team(multi, "@b: go");
    rig.idle(ids[1]).await;
    let b_prompt = rig.script.prompts_for("b")[0].clone();
    assert!(
        b_prompt.contains("2. This team has a Lead: @a."),
        "{b_prompt}"
    );
    assert!(b_prompt.contains("- @b: Builder."), "{b_prompt}");
    rig.idle(ids[0]).await;
    let a_prompt = rig.script.prompts_for("a")[0].clone();
    assert!(a_prompt.contains("after reopen"), "{a_prompt}");
    let roles = rig
        .h
        .reader
        .load_multi_session(multi)
        .await
        .unwrap()
        .multi
        .roles;
    assert_eq!(
        roles,
        vec![
            xade_core::MemberRole {
                handle: "a".into(),
                role: "Lead".into()
            },
            xade_core::MemberRole {
                handle: "b".into(),
                role: "Builder".into()
            }
        ]
    );
}

#[tokio::test]
async fn promoting_a_session_with_a_roled_team_stores_roles() {
    let mut rig = rig().await;
    let mut team = roster("Promote");
    team.members[0].role = "lead".into();
    team.members[1].role = "Builder".into();
    rig.h.tx.send(ManagerCmd::SaveTeam(team.clone())).unwrap();
    rig.event(|k| matches!(k, AppEventKind::TeamSaved(_))).await;
    let source_id = rig.session("a").await;
    rig.h
        .tx
        .send(ManagerCmd::PromoteToMulti {
            source_session_id: source_id,
            workspace_id: rig.h.workspace_id,
            cwd: rig.h.cwd.clone(),
            title: "Promoted".into(),
            members: vec![
                xade_core::MultiMemberSpec {
                    provider_id: ProviderId::Claude,
                    model_id: "a".into(),
                    effort: Effort::Default,
                    auto_mode: true,
                    name: String::new(),
                    role: "  LEAD ".into(),
                },
                xade_core::MultiMemberSpec {
                    provider_id: ProviderId::Claude,
                    model_id: "b".into(),
                    effort: Effort::Default,
                    auto_mode: true,
                    name: String::new(),
                    role: "builder".into(),
                },
            ],
            team_id: Some(team.id),

            setup: None,
        })
        .unwrap();
    let ev = rig
        .event(|k| matches!(k, AppEventKind::MultiPromoted { .. }))
        .await;
    let AppEventKind::MultiPromoted { multi, .. } = ev.kind else {
        unreachable!()
    };
    let expected = vec![
        xade_core::MemberRole {
            handle: "a".into(),
            role: "Lead".into(),
        },
        xade_core::MemberRole {
            handle: "b".into(),
            role: "Builder".into(),
        },
    ];
    assert_eq!(multi.roles, expected);
    xade_runtime::flush(&rig.h.writer).await;
    let loaded = rig.h.reader.load_multi_session(multi.id).await.unwrap();
    assert_eq!(loaded.multi.roles, expected);
}

#[tokio::test]
async fn create_resolves_saved_style_for_the_chat() {
    let mut rig = rig().await;

    let mut lead = roster("Lead");
    lead.members[0].role = "Lead".into();
    let lead = rig.save_team(lead).await;
    let (multi, ids) = rig.team_of(&["a", "b"], Some(lead.id)).await;
    xade_runtime::flush(&rig.h.writer).await;
    assert_eq!(
        rig.h
            .reader
            .load_multi_session(multi)
            .await
            .unwrap()
            .multi
            .style,
        Some(TeamStyle::LeadDirects)
    );
    rig.send_team(multi, "@b: go");
    rig.idle(ids[1]).await;
    let prompt = rig.script.prompts_for("b")[0].clone();
    assert!(prompt.contains("2. This team has a Lead: @a."), "{prompt}");
    assert!(
        prompt.contains("How this team works: the Lead directs."),
        "{prompt}"
    );

    let no_lead = rig.save_team(roster("NoLead")).await;
    let (multi, _) = rig.team_of(&["a", "b"], Some(no_lead.id)).await;
    xade_runtime::flush(&rig.h.writer).await;
    assert_eq!(
        rig.h
            .reader
            .load_multi_session(multi)
            .await
            .unwrap()
            .multi
            .style,
        None
    );

    let mut plan_no_lead = roster("PlanNoLead");
    plan_no_lead.members[0].role = "Builder".into();
    plan_no_lead.style = Some(TeamStyle::PlanTogetherFirst);
    let plan_no_lead = rig.save_team(plan_no_lead).await;
    let (multi, _) = rig.team_of(&["a", "b"], Some(plan_no_lead.id)).await;
    xade_runtime::flush(&rig.h.writer).await;
    assert_eq!(
        rig.h
            .reader
            .load_multi_session(multi)
            .await
            .unwrap()
            .multi
            .style,
        None
    );
}

#[tokio::test]
async fn promote_stores_style_and_later_team_changes_leave_the_chat_alone() {
    let mut rig = rig().await;
    let mut team = roster("PromoteStyle");
    team.members[0].role = "Lead".into();
    team.members[1].role = "Builder".into();
    team.style = Some(TeamStyle::PlanTogetherFirst);
    let team = rig.save_team(team).await;
    let source_id = rig.session("a").await;
    rig.h
        .tx
        .send(ManagerCmd::PromoteToMulti {
            source_session_id: source_id,
            workspace_id: rig.h.workspace_id,
            cwd: rig.h.cwd.clone(),
            title: "Promoted".into(),
            members: vec![
                xade_core::MultiMemberSpec {
                    provider_id: ProviderId::Claude,
                    model_id: "a".into(),
                    effort: Effort::Default,
                    auto_mode: true,
                    name: String::new(),
                    role: "Lead".into(),
                },
                xade_core::MultiMemberSpec {
                    provider_id: ProviderId::Claude,
                    model_id: "b".into(),
                    effort: Effort::Default,
                    auto_mode: true,
                    name: String::new(),
                    role: "Builder".into(),
                },
            ],
            team_id: Some(team.id),

            setup: None,
        })
        .unwrap();
    let ev = rig
        .event(|k| matches!(k, AppEventKind::MultiPromoted { .. }))
        .await;
    let AppEventKind::MultiPromoted { multi, .. } = ev.kind else {
        unreachable!()
    };
    assert_eq!(multi.style, Some(TeamStyle::PlanTogetherFirst));
    xade_runtime::flush(&rig.h.writer).await;
    assert_eq!(
        rig.h
            .reader
            .load_multi_session(multi.id)
            .await
            .unwrap()
            .multi
            .style,
        Some(TeamStyle::PlanTogetherFirst)
    );

    let mut edited = team.clone();
    edited.style = Some(TeamStyle::OpenDiscussion);
    rig.save_team(edited).await;
    rig.h.tx.send(ManagerCmd::DeleteTeam(team.id)).unwrap();
    rig.event(|k| matches!(k, AppEventKind::TeamDeleted(_)))
        .await;
    xade_runtime::flush(&rig.h.writer).await;
    let loaded = rig.h.reader.load_multi_session(multi.id).await.unwrap();
    assert_eq!(loaded.multi.style, Some(TeamStyle::PlanTogetherFirst));
}

#[tokio::test]
async fn phase_one_chat_with_lead_and_no_style_reopens_without_style_text() {
    let mut rig = rig().await;
    let now = time::OffsetDateTime::now_utc();
    let multi_id = MultiSessionId::new();
    let multi = MultiSession {
        id: multi_id,
        workspace_id: rig.h.workspace_id,
        title: "Old".into(),
        preview_snippet: String::new(),
        created_at: now,
        updated_at: now,
        team_id: None,
        archived: false,
        roles: vec![xade_core::MemberRole {
            handle: "a".into(),
            role: "Lead".into(),
        }],
        style: None,

        inline_instructions: None,
    };
    let mut ids = Vec::new();
    let mut sessions = Vec::new();
    for (model, handle) in [("a", "a"), ("b", "b")] {
        let id = SessionId::new();
        ids.push(id);
        sessions.push(Session {
            id,
            workspace_id: rig.h.workspace_id,
            provider_id: ProviderId::Claude,
            provider_session_id: None,
            origin: SessionOrigin::Xade,
            title: handle.into(),
            preview_snippet: String::new(),
            model_id: model.into(),
            effort: Effort::Default,
            sent_model_id: String::new(),
            sent_effort: Effort::Default,
            auto_mode: true,
            checks_enabled: true,
            checks_announced: true,
            instructed_session: None,
            usage: UsageTotals::default(),
            created_at: now,
            updated_at: now,
            multi_session_id: Some(multi_id),
            agent_handle: Some(handle.into()),
            schedule_status: None,
            archived: false,
            worktree_path: None,
            worktree_landed_at: None,
        });
    }
    rig.h
        .writer
        .send(WriteOp::InsertMultiSession {
            multi,
            members: sessions,
        })
        .unwrap();
    xade_runtime::flush(&rig.h.writer).await;
    rig.h.tx.send(ManagerCmd::OpenMulti { multi_id }).unwrap();
    let ev = rig
        .event(|k| matches!(k, AppEventKind::MultiOpened { .. }))
        .await;
    let AppEventKind::MultiOpened { multi, .. } = ev.kind else {
        unreachable!()
    };
    assert_eq!(multi.style, None);
    rig.idle(ids[0]).await;
    rig.idle(ids[1]).await;
    rig.send_team(multi_id, "@b: hi");
    rig.idle(ids[1]).await;
    let prompt = rig.script.prompts_for("b")[0].clone();
    assert!(prompt.contains("2. This team has a Lead: @a."), "{prompt}");
    assert!(
        prompt.contains("Only the Lead messages other teammates"),
        "{prompt}"
    );
    assert!(!prompt.contains("How this team works:"), "{prompt}");
}

#[tokio::test]
async fn open_discussion_with_lead_routes_by_name_and_survives_reopen() {
    let mut rig = rig().await;
    let mut team = roster("Open");
    team.members[0].role = "Lead".into();
    team.members[1].role = "Builder".into();
    team.style = Some(TeamStyle::OpenDiscussion);
    let team = rig.save_team(team).await;
    rig.script.say(
        "b",
        &[
            r##"<broadcast to="@c">peer note</broadcast>"##,
            "<broadcast>no one named</broadcast>",
        ],
    );
    let (multi, ids) = rig.team_of(&["a", "b", "c"], Some(team.id)).await;
    xade_runtime::flush(&rig.h.writer).await;
    assert_eq!(
        rig.h
            .reader
            .load_multi_session(multi)
            .await
            .unwrap()
            .multi
            .style,
        Some(TeamStyle::OpenDiscussion)
    );

    rig.send_team(multi, "@b: go");
    rig.idle(ids[1]).await;
    rig.idle(ids[2]).await;
    assert!(rig.script.prompts_for("a").is_empty());
    let b_prompt = rig.script.prompts_for("b")[0].clone();
    assert!(
        b_prompt.contains("How this team works: open discussion."),
        "{b_prompt}"
    );
    assert!(
        b_prompt.contains("You can also message other teammates by name"),
        "{b_prompt}"
    );
    let c_prompt = rig.script.prompts_for("c")[0].clone();
    assert!(
        c_prompt.contains("Direct message from @b (only you see this):\npeer note"),
        "{c_prompt}"
    );
    assert!(
        c_prompt.contains(
            "normal text is for the user only; message the Lead with <broadcast to=\"@a\">...</broadcast>, or another teammate by name with <broadcast to=\"@handle\">...</broadcast>"
        ),
        "{c_prompt}"
    );

    rig.send_team(multi, "@b: again");
    rig.idle(ids[1]).await;
    rig.idle(ids[0]).await;
    assert_eq!(rig.script.prompts_for("c").len(), 1);
    let a_prompt = rig.script.prompts_for("a")[0].clone();
    assert!(
        a_prompt.contains("Direct message from @b (only you see this):\nno one named"),
        "{a_prompt}"
    );
    xade_runtime::flush(&rig.h.writer).await;
    let stored_targets: Vec<Vec<String>> = rig
        .h
        .reader
        .load_multi_session(multi)
        .await
        .unwrap()
        .team_messages
        .iter()
        .filter_map(|m| match &m.kind {
            xade_core::TeamMessageKind::Broadcast { targets, .. } => Some(targets.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        stored_targets,
        [vec!["c".to_string()], vec!["a".to_string()]]
    );

    rig.h
        .tx
        .send(ManagerCmd::CloseMulti { multi_id: multi })
        .unwrap();
    rig.event(|k| matches!(k, AppEventKind::MultiClosed { .. }))
        .await;
    rig.h
        .tx
        .send(ManagerCmd::OpenMulti { multi_id: multi })
        .unwrap();
    rig.event(|k| matches!(k, AppEventKind::MultiOpened { .. }))
        .await;
    rig.idle(ids[0]).await;
    rig.idle(ids[1]).await;
    rig.idle(ids[2]).await;

    rig.script.say(
        "b",
        &[
            r##"<broadcast to="@c">after reopen peer</broadcast>"##,
            "<broadcast>after reopen no one</broadcast>",
        ],
    );
    rig.send_team(multi, "@b: third");
    rig.idle(ids[1]).await;
    rig.idle(ids[2]).await;
    assert_eq!(rig.script.prompts_for("a").len(), 1);
    assert_eq!(
        rig.h
            .reader
            .load_multi_session(multi)
            .await
            .unwrap()
            .multi
            .style,
        Some(TeamStyle::OpenDiscussion)
    );
    let c_prompt = rig.script.prompts_for("c")[1].clone();
    assert!(
        c_prompt.contains("Direct message from @b (only you see this):\nafter reopen peer"),
        "{c_prompt}"
    );
    assert!(
        c_prompt.contains(
            "normal text is for the user only; message the Lead with <broadcast to=\"@a\">...</broadcast>, or another teammate by name with <broadcast to=\"@handle\">...</broadcast>"
        ),
        "{c_prompt}"
    );

    rig.send_team(multi, "@b: fourth");
    rig.idle(ids[1]).await;
    rig.idle(ids[0]).await;
    assert_eq!(rig.script.prompts_for("c").len(), 2);
    let a_prompt = rig.script.prompts_for("a")[1].clone();
    assert!(
        a_prompt.contains("Direct message from @b (only you see this):\nafter reopen no one"),
        "{a_prompt}"
    );
    xade_runtime::flush(&rig.h.writer).await;
    let stored_targets: Vec<Vec<String>> = rig
        .h
        .reader
        .load_multi_session(multi)
        .await
        .unwrap()
        .team_messages
        .iter()
        .filter_map(|m| match &m.kind {
            xade_core::TeamMessageKind::Broadcast { targets, .. } => Some(targets.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        stored_targets,
        [
            vec!["c".to_string()],
            vec!["a".to_string()],
            vec!["c".to_string()],
            vec!["a".to_string()]
        ]
    );
}

#[tokio::test]
async fn copying_a_team_keeps_its_style() {
    let mut rig = rig().await;
    let mut team = roster("Styled");
    team.style = Some(TeamStyle::OpenDiscussion);
    let team = rig.save_team(team).await;
    rig.h
        .tx
        .send(ManagerCmd::CopyTeam {
            source_id: team.id,
            members_override: None,
        })
        .unwrap();
    let ev = rig
        .event(|k| matches!(k, AppEventKind::TeamCopied(_)))
        .await;
    let AppEventKind::TeamCopied(copy) = ev.kind else {
        unreachable!()
    };
    assert_eq!(copy.style, Some(TeamStyle::OpenDiscussion));
    assert_eq!(
        rig.store().get(copy.id).unwrap().unwrap().style,
        Some(TeamStyle::OpenDiscussion)
    );
}

fn spec(model: &str) -> MultiMemberSpec {
    MultiMemberSpec {
        provider_id: ProviderId::Claude,
        model_id: model.into(),
        effort: Effort::Default,
        auto_mode: true,
        name: String::new(),
        role: String::new(),
    }
}

async fn one_off_with_instructions(
    rig: &mut Rig,
    instructions: &str,
) -> (MultiSessionId, Vec<SessionId>) {
    rig.h
        .tx
        .send(ManagerCmd::CreateMulti {
            workspace_id: rig.h.workspace_id,
            cwd: rig.h.cwd.clone(),
            title: "one off".into(),
            members: vec![spec("a"), spec("b")],
            team_id: None,
            setup: Some(TeamSetup {
                style: None,
                builders_use_worktrees: false,
                instructions: Some(instructions.into()),
            }),
        })
        .unwrap();
    let ev = rig
        .event(|k| matches!(k, AppEventKind::MultiCreated { .. }))
        .await;
    let AppEventKind::MultiCreated { multi, members } = ev.kind else {
        unreachable!()
    };
    let ids: Vec<SessionId> = members.iter().map(|m| m.id).collect();
    rig.idle(*ids.last().unwrap()).await;
    (multi.id, ids)
}

#[tokio::test]
async fn inline_instructions_reach_members_after_reopen_and_in_a_promotion() {
    let mut rig = rig().await;
    let (multi, ids) = one_off_with_instructions(&mut rig, "stay inline").await;
    rig.h
        .tx
        .send(ManagerCmd::CloseMulti { multi_id: multi })
        .unwrap();
    rig.event(|k| matches!(k, AppEventKind::MultiClosed { .. }))
        .await;
    rig.h
        .tx
        .send(ManagerCmd::OpenMulti { multi_id: multi })
        .unwrap();
    rig.event(|k| matches!(k, AppEventKind::MultiOpened { .. }))
        .await;
    rig.idle(*ids.last().unwrap()).await;
    rig.send_team(multi, "@a: after reopen");
    rig.idle(ids[0]).await;
    let prompt = rig.script.prompts_for("a")[0].clone();
    assert!(
        prompt.contains("[Team Instructions]\nstay inline\n[End Team Instructions]"),
        "{prompt}"
    );

    let source_id = rig.session("a").await;
    rig.h
        .tx
        .send(ManagerCmd::PromoteToMulti {
            source_session_id: source_id,
            workspace_id: rig.h.workspace_id,
            cwd: rig.h.cwd.clone(),
            title: "Promoted".into(),
            members: vec![spec("a"), spec("b")],
            team_id: None,
            setup: Some(TeamSetup {
                style: None,
                builders_use_worktrees: false,
                instructions: Some("promoted inline".into()),
            }),
        })
        .unwrap();
    let ev = rig
        .event(|k| matches!(k, AppEventKind::MultiPromoted { .. }))
        .await;
    let AppEventKind::MultiPromoted { multi, members, .. } = ev.kind else {
        unreachable!()
    };
    let promoted_ids: Vec<SessionId> = members.iter().map(|(s, _)| s.id).collect();
    rig.idle(*promoted_ids.last().unwrap()).await;
    rig.send_team(multi.id, "@b: go");
    rig.idle(promoted_ids[1]).await;
    let prompt = rig.script.prompts_for("b")[0].clone();
    assert!(
        prompt.contains("[Team Instructions]\npromoted inline\n[End Team Instructions]"),
        "{prompt}"
    );
}

#[tokio::test]
async fn saving_a_running_one_off_as_a_team_moves_inline_instructions_to_the_team_file() {
    let mut rig = rig().await;
    let (multi, ids) = one_off_with_instructions(&mut rig, "carry me").await;
    let team = SavedTeam {
        id: TeamId::new(),
        name: "Kept".into(),
        members: ["a", "b"]
            .map(|model| SavedTeamMember {
                provider_id: ProviderId::Claude,
                model_id: model.into(),
                effort: Effort::Default,
                name: String::new(),
                lead: false,
                role: String::new(),
            })
            .to_vec(),
        style: None,
        builders_use_worktrees: false,
        bare_handles: true,
    };
    let team = rig.save_team(team).await;
    rig.h
        .tx
        .send(ManagerCmd::LinkMultiTeam {
            multi_id: multi,
            team_id: team.id,
        })
        .unwrap();
    rig.event(|k| matches!(k, AppEventKind::MultiTeamLinked { .. }))
        .await;
    let (text, _) = rig.store().read_instructions(team.id).unwrap();
    assert_eq!(text, "carry me");
    xade_runtime::flush(&rig.h.writer).await;
    let stored = rig.h.reader.load_multi_session(multi).await.unwrap();
    assert_eq!(stored.multi.inline_instructions, None);

    // Later edits to the team's file now reach the chat, which inline instructions would shadow.
    rig.store()
        .write_instructions(team.id, "edited later", None)
        .unwrap();
    rig.send_team(multi, "@b: go");
    rig.idle(ids[1]).await;
    let prompt = rig.script.prompts_for("b")[0].clone();
    assert!(
        prompt.contains("[Team Instructions]\nedited later\n[End Team Instructions]"),
        "{prompt}"
    );
    assert!(!prompt.contains("carry me"), "{prompt}");
}
