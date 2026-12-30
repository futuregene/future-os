# FutureOS Council

[中文](council.zh-CN.md) · [Design and development](../design/council.md)

Describe the outcome you want and what is off limits. Leave routine details to your assistant without watching the conversation. A phone can show work from several computers together. **Check the computer on each card.** Projects, settings and receipts stay with their original computer. Your phone and desktop keep separate drafts and seen markers.

## Open Council

1. Sign in on the work computer and open **Settings → Council** there or on a paired phone. Confirming **Enable Council** turns on routing (Decider), background filing and automatic replies with execution for eligible assignments. Routing and filing may send cleaned excerpts to Future and use account credits. The main model receives review evidence; for CLI models, the corresponding CLI service handles it. Opening settings alone does not start a scan.
2. On your phone, tap **⋯ → Council** at the top right of the conversation list. On desktop, open **Council** in the sidebar. When you first open one computer’s Council, let the computer group past conversations or skip to Chat. If Decider is on, review the notice before a platform-assisted scan.
3. While reading, Council shows the conversation count, total and percentage. It then groups the conversations and opens **Projects** with suggestions above existing projects, one row per project. Expand a row to rename a new project, uncheck conversations or add it separately. Or select **Add all** and confirm the project and conversation totals. Suggestions with stronger evidence come first. Conversation count breaks ties; repeated wording alone does not establish a shared goal. New projects usually require three distinct conversations. One or two can qualify for review if you explicitly name the project, use a registered project workspace, or your requests corroborate the model’s proposal. Manual creation and additions to existing projects have no such minimum.
4. Sort projects by recent activity, name or conversation count. On a phone with multiple projects, tap the current order next to the list heading to change it. Sorting only changes the display.

**Rescan:** In Projects, choose **Rescan history** (**Rescan** on mobile). This replaces unconfirmed suggestions only. Files and confirmed projects stay in place. Confirming a default-model scan sends eligible project names, plus workspace labels, titles and excerpts from the first two meaningful user messages of unfiled conversations. Charges may apply. If the confirmation mentions existing conversations, the computer also sends titles and short request excerpts from up to two confirmed conversations per project to distinguish similar projects. Those conversations cannot be reassigned by the scan. Private topics such as health, family and finances are included. The computer still removes recognizable credentials and excludes assistant replies, project memory and internal briefs. Even a single matching conversation can be suggested for an existing project. Confirm to add it there without creating another project. If the default model cannot be used safely or its answer is invalid, the computer uses local analysis.

**Why did the count change?** Scans only count top-level conversations, not their child sessions. Global scans leave out conversations that are already filed, dismissed or temporarily ineligible. Scans exclude scheduled task sessions and can leave uncertain conversations unfiled instead of proposing an “Other” project. Local analysis uses a fixed order, regardless of which conversations you opened most recently. It may group conversations differently from the model; the list tells you when it was used instead. With unchanged materials, projects, consent and default model, Council can reuse the previous complete, valid model suggestions without another model call.

**Don’t want a suggestion?** Select the trash icon on the right of the row and confirm **Remove suggestion**. This removes the entire suggestion, not the original conversations. To remove a group you already added, open project details, choose **Remove project** (**Delete project** on mobile) and confirm. This removes the grouping and project memory, not the original conversations or files. Linked work, chat or other protected records can block removal. Background filing and global rescans skip dismissed conversations; you can still add them manually.

**How new work runs:** New Council execution sessions default to full access. Tools can run commands and change files outside the workspace without per-action approval. Read-only tasks and sessions with tools explicitly disabled stay tool-free. Existing conversations and global settings are unchanged. Choices you reserve still appear as to-dos. After a restart, refresh and answer the current card.

**Start here next time:** Tap **⋯** at the top right of the phone’s conversation list, then **Startup** beside Council. From **All desktops**, choose **Open Council for all desktops on startup**. With one computer selected you can set up single-computer startup. An existing single-computer choice never expands automatically. The setting is off by default and affects only this phone. On normal launch the original computer must be selected and connected with the same pairing and account. Notifications and work in progress take priority. Opening the dialog doesn’t mark to-dos seen.

The first tour is optional. Replay it with **⋯ → Council guide** in a single computer’s Council on mobile or **?** on desktop. Cards marked **Example** are for practice and send nothing.

## One input for questions and tasks

**Chat** opens by default. Ask “What are the trade-offs?” and then start a different topic without waiting. Each reply links to the message it answers. Follow that link to the original and return to where you were.

- **Quote:** Quote your own messages or Council replies. On desktop, select a passage before choosing Quote. On mobile, swipe or hold a message and tap its quote near the composer to select a passage. Quote up to eight messages from the same project scope and computer. On mobile, tap **More → Search messages** to find older messages by text, date or project.
- **Open a card:** Review a to-do, inspect a specific result or open a project. Opening a card never submits an answer or accepts a delivery. If the record has changed, check the current question or project instead.
- **Just send your message.** Ask “How is this report structured?” for an answer. A clear request like “Turn this report into a PDF” can start work immediately and may use credits. Say “Just discuss, don’t edit” for discussion only. If Council proposes a task, it waits for confirmation. Older work computers still require confirmation.
- **Calculate or check the latest news.** On a computer that supports routing, Council can do arithmetic in chat. For a single live public fact such as the current temperature, a temporary assistant can search the web without creating a task. It receives just the question and local time, not chat history or quotes. “What’s new on Hacker News?” can start a new worker to check and summarize the feed.
- **Choosing a project is optional.** Use **+** to specify one, quote a message in it, or name it explicitly. Council can ask which project you mean. Independent tasks start in a fresh workspace. The worker receives your original request and chosen quotes, not the entire conversation. Quote a previous plan to carry it forward.
- **Start, continue or add instructions:** On a computer supporting routing, an independent request can start a new session. Name a registered workspace explicitly to use it. Quote the original message or identify the project and task to follow up. Council can resume an eligible finished Council worker or queue one update for a running one without interrupting it. Quotes cannot be queued; wait until that turn ends. If asked which task you mean, answer next. For status only, say “Check progress, don’t act.”
- **After sending:** Check the status under your original message. Open a to-do to decide; handle any permission requests from other sessions in the source conversation. A result after your decision links back to the original request rather than repeating it. A filename records a write during that run, not current contents or acceptance. Delivery and verification require separate records. Local attachments still require confirmation and do not go to the main model.
- **Main model:** Choose **Settings → Council → Main model**. Choose any enabled model on the work computer, including CLI models, or follow the computer default. For a new task the main model can select another enabled model. Otherwise the worker inherits the model used for this turn. Existing sessions keep their model. Routing needs a model supporting tool calls. The main model can consult recent work, status, to-do options, confirmed choices and recorded filenames, and request scoped excerpts of text or report previews. It also receives recent conversation context and your explicit quotes. One turn may use multiple billable calls. Partial records cannot establish that all work is done.

## Follow-ups, notes and versions

When a request from the global conversation creates a project, its confirmed decisions and result still belong to the original conversation. Other work in the project does not become part of that context.

Ask for two quotes, ask about the weather, then ask “Which of those quotes was lower?” Council pairs recent requests with their answers. The main model can answer directly or read known results for detail. Quote the original message or name the project if the history is long or the reference ambiguous.

Open a preview in **Results** or from a chat card and choose **Annotate**. Select an HTML heading, paragraph or table cell, or mark a location on a PDF, PPT or PPTX page. Type beside the selection and choose **Add** or **Add note**. This does not send anything. Your notes appear in a list above the bottom input. Select a row to edit the note in place, or remove it. Collect up to 12 notes across pages of one version. Type overall instructions in the bottom input to include them with the batch. **Ask only** requests an answer without dispatch. **Request revision** can resume the source worker and use credits. These are notes to Council, not embedded PDF or Office comments.

Once revised, use the same result card to inspect earlier versions. Older editions are for reading and questions; switch to the latest one to request changes. Verification never carries over. Ask for a separate new session to create an independent deliverable.

Document previews require Python 3 and Poppler on the working computer, plus LibreOffice for presentations. The worker must publish a page preview when creating the document. Previous file links alone cannot restore it. These static pages may differ in layout or fonts and do not play animations. If a preview is unavailable, open the source conversation for the file. The main model receives notes, locations and text excerpts, not every image; describe a visual detail when needed.

## Review several computers on your phone

In the conversation list, choose **All desktops**, then **⋯ → Council**. Your phone opens the last computer you chose if it’s available. Tap its name at the top right to switch. Only connected computers with Council enabled and accessible appear. To see chat, to-dos, projects and results together, choose **More → Combined view**. Projects with the same name stay separate. Open a card for details on its own computer.

- **2+ waiting** means at least two questions. Not every computer has returned a count. Offline or inaccessible does not mean empty, and other computers remain usable. The briefing counts loaded records only.
- Tap **Review →** to answer questions from different computers. Check the question and computer before submitting, snoozing or skipping. Use **Open conversation → Back to question** to keep your place and selection. If a question has changed, return to the overview and refresh. Unconfirmed replies are not resent automatically.
- Tap **More → New work** at the top right. Choose a destination unless you’ve filtered to one computer. **More → Computer settings** changes only the chosen computer. Use **More → Open one computer** to organize history, browse older records or replay the guide.
- The phone combines views only. It does not merge projects or share messages, files, permissions or project memory between computers.

## Where do I find the result?

Try “Compare these two quotes including shipping, but don’t order yet.” The assistant can do the math within existing permissions without asking which quote to read first. A new permission or a material trade-off between price and timing is your call.

- **To-dos** lists questions, decisions and permission requests. Invitations are optional. Find completed work in **Results** and active work in **Running**.
- **Running** shows the number of active conversations in the center. Select a planet to inspect its conversation. For activity and controls, click the center on desktop or tap **Details and receipts** on mobile. On desktop, hovering over a planet or moving keyboard focus into the orbit pauses the animation. The planets stay still when reduced motion is on.
- **Projects** brings work, materials and decisions for one goal together.
- **Results** keeps deliveries, versions, evidence and previews available even after you read them. Reply excerpts and previews without a delivery are separate. They need no mandatory sign-off and are not proof that a check passed. Scroll down to load older results automatically. The combined phone view covers loaded records from connected computers. Open the original computer to scroll further back. Use the three-dot button on a card, then choose **Delete result** and confirm to remove it from this computer. The original conversation and its messages are kept.

## Check your to-dos and answer questions

**Today’s to-dos** counts loaded questions awaiting your reply (including invitations) and permission requests. It excludes snoozed questions, queued auto-replies and deliveries. To find older conversations or pinned notes, open **All to-dos** for one computer and select **History**.

**Start with Decision cards.** Read the status and project on each card. Invitations ask you to join in. Verified items need no reply. On the phone’s combined board, all cards share one background. A soft green badge marks decisions, and warm text flags permission requests or issues. An ended run alone is not a verified result. Review permissions separately in the original conversation. Use the three-dot button on a permission card, then choose **Delete approval** and confirm to remove that to-do card on this device. It does not approve or reject the request or delete the original conversation, and a new approval will appear again.

- **Desktop and remote desktop:** Questions with deadlines come first. Permission requests appear separately. Switch to **Compact list** to scan more items, or choose **Card grid** to switch back. Open a card for the full text. **Review one by one** takes you through human choices, not queued auto-replies. Open an auto-reply card separately to inspect it.
- **Phone:** Start in one column. In a single computer’s **All to-dos**, choose **Grid** when screen width and text size allow. The combined briefing reminds you to check the computer’s name. After hiding the tip, tap the question mark there to see it again.

The phone’s **waiting** number counts pending questions in the latest hint, not unread items. A **green dot** means this device hasn’t shown at least one of them. Scroll to see individual cards. Opening the list doesn’t clear offscreen cards on current hosts. **Mark all to-dos seen** includes filtered to-dos in the current snapshot. Neither action sends an answer.

1. Open a to-do (**Review and reply** on desktop). Check the project, original request, deadline if shown and options. On the phone, expand **Background and project details** if needed. For more context, open the conversation and use **Back to question**. If the question changed, review it again rather than reusing an old answer.
2. Try any estimate. Changing a print run can change which printer costs less. Check the source and assumptions; changing the quantity doesn’t choose a printer or place an order. Add the quantity to your note if it matters.
3. Choose, add a note if needed, check the recipient and submit. Or snooze the question. Answering does not grant tool permissions in another conversation.

To see what the assistant decided for you, check the activity records under **Running**. **Sent means handed off, not finished.** The inbox checks active work first and revisits older conversations in batches. Updates can lag. For missing items, refresh, page through **All to-dos** or the project, or open the source. Search and filters cover loaded records only. Older hosts may mark a whole list seen or lack paging.

## Start work and find it again

Try “Make a weekend camping checklist, grouped by purpose.” You don’t have to create a project or choose a model first.

- **Phone:** In the combined view, tap **More → New work**. In a single computer’s Council, type at the bottom of To-dos or Projects and tap the arrow. Results and Running hide the input but keep your draft when you return. Write what you need and tap **Send** directly; you don’t have to choose a project or a mode first.
- **Desktop:** Describe the task and click **Send task**. No project or mode selection is required. Requests from a project page stay in that project. Use **More options** for a workspace, acceptance criteria or references.
- **Images and files:** For a task or discussion on this computer, click **+**, drop files or paste them. Review the attachments and describe what to do with them. Only the execution conversation receives attachments, not the routing model. Paired computers and notes do not accept local attachments.
- **Automatic routing:** A configured local model can look up project details, conversation excerpts and shareable memory. Otherwise, an authorized Decider can use the cleaned request, project names and conversation titles for account credits. With neither available, Council uses explicit wording and matches project names. Say “just save a note”, “just discuss” or “don’t change anything yet” to limit the action. If a decision is unclear, edit the saved draft and send again.
- **Specific requirements?** Include them in your request or add completion criteria in the options. Check the recipients and titles before sharing references across projects.

- **Projects → New project** only needs a name. On desktop, select **Edit project agreement** at the top right of the project page to add a goal or description. With automatic filing on, the work computer checks for matches in the background. Desktop shows **Find related conversations** only when automatic filing is off. A manual search replaces unconfirmed suggestions.
- The project overview shows assignment and delivery counts, recent work and ideas. Open a loaded source to check it. The project lists its conversations directly.

### What gets filed automatically?

On a new account, after the first scan finishes, the work computer checks a batch about every 15 minutes while signed in and running. The recommended setup allows authorized models to help. Existing settings are preserved. It can add clear matches or create a project. It leaves pending scan suggestions for you and skips busy, waiting or manually removed conversations. It won’t move a conversation between projects.

For projects with memory, check each suggested addition before confirming. Joining sends nothing, but future assignments may use shareable project memory. Local-only notes stay off paired devices. Forgetting a note does not erase earlier messages. Correct mistakes by changing the conversation’s project.

Turning off Council stops background filing without removing memberships. Upgrading preserves earlier local-only choices. To use the new defaults, turn Council off and confirm activation again. A [configured local model](../design/council.md#let-a-local-model-decide-project-membership) can read excerpts of your messages. Use only a trusted service. The first scan and manual searches are separate from background filing.

**Decider** is included when you enable Council. It uses credits and can receive workspace labels, titles, request excerpts and project details. Routing suggestions and automatic model selection can also send a draft excerpt, phase and candidate model names. Turning Council off cannot recall data already sent.

**Routing timeout:** With a Future main model and Decider enabled, both can start together. A direct reply does not wait for Decider. Only a proposed web lookup or handoff waits for the remainder of the 3-second window. A timely recommendation to reply or hold blocks that action; Council may ask the main model to answer or clarify instead. Without timely advice, the main model works within the existing permissions. For task intake, routing advice or automatic model selection, the same account’s Future main model can still make one tool-free fallback call using the same cleaned data and candidates. Each request may use credits.

## Check progress or take over one assignment

Start by describing what you want. Expand the work options and choose **Ask first** to keep the final reply while allowing suggestions. **Take over** prevents automatic review and replies; a new assignment in this mode starts without tools. Following existing settings never enables extra permissions.

**Running** counts openable main conversations, not projects. Several running subtasks under one conversation count once. Select a planet or name and open the original conversation. Compaction alone, pending approvals and finished runs do not count separately. Local desktop shortcuts require a corresponding active desktop thread. An unavailable count is not an all-clear.

From the records in **Running**, open progress to see the request, acceptance criteria and timeline. Even from the phone’s combined board, you control just that work on its own computer.

| What you want | Choose | What happens |
|---|---|---|
| Add a detail | Supplement | The computer saves your note for the end of this run. |
| Change course | Redirect | Requests a stop first. Sends only after a confirmed end and fresh safety checks. |
| Hold automatic replies | More actions → Pause | Current tools continue. Resuming doesn’t resend old replies or held notes. |
| End the current run | Request stop | Targets only this run and pauses automation. Wait for confirmation. Prior changes remain. |
| Make your own decisions | More actions → Take over or hand back | Handing back uses existing settings only. Sent replies can’t be recalled. |

Only one note can wait at a time. Cancel it before forwarding. Follow-ups may incur model charges; tool-free work stays tool-free. If a question needs answering, the environment changes, a day passes or delivery is uncertain, check the original conversation rather than submitting again. **Recorded, delivered, ended and verified mean different things.**

## Which questions can Council answer automatically?

Automatic reviews use the Council main model, including local and CLI models. Without an explicit selection, they follow the work computer’s default. Reviews run separately without tools. If the model is unavailable, the question remains yours; Council does not send it to another provider. Changing the main model stops pending automatic replies from the previous model. An upgrade preserves explicitly pinned reviewers, project scopes and limits. Only eligible single-choice questions on new assignments qualify. Global review skips paused projects and work you lead or explore together.

- **Suggest only:** You decide whether to edit and send. Copying a suggestion doesn’t send it.
- **Formatting only:** Council may answer exact report length or layout choices. The follow-up has no tools.
- **Auto-reply and execute:** Delegate both the stage and the assignment, with explicit acceptance criteria. Also allows standard choices about tests versus implementation first, local draft format and local prototype layout. The original conversation can continue for one turn and **edit files using existing session permissions**. Exploration, read-only work and ordinary full-access conversations don’t qualify. This cannot approve tools, payments, external sends, deletion or publishing.

The reviewer gets checked question details and options, not the transcript. Reviewing a standard execution choice also shares the checked task and acceptance criteria. Review charges depend on the selected service. The default is five reviews per UTC day across eligible projects, including failures. Follow-up work can cost extra.

To intervene, use **Stop auto-reply**. Editing a draft won’t stop it. Council waits at least 60 seconds after queuing; the reply expires after 15 minutes. At most one automatic answer per assignment. Negative feedback switches the entire active scope to suggestions, including all projects if selected. It cannot undo a send.

The comparison counts how often your manual single choices without notes matched an earlier suggestion. It resets when review settings change. Agreement is not accuracy. **Learn preferences** is separate: it uses your choices and explicitly endorsed automatic replies within the same project and category. Turning off learning or review clears preferences.

Open recent decisions in **Activity** for the choice, reason and follow-up. **Ask me next time** applies only to that project and topic. Future assignments also tell the assistant which topics need you, without sending your voting history. Resetting it does not resend an old answer. To correct a sent decision, open the source or start a tool-free correction discussion when available. This does not restore files.

Earlier settings may allow paid advice for other single choices. Only checked questions, context and options are sent. **This never expands automatic execution.** Comparisons identify repeat choices in the same project, phase and topic. With learning enabled, a failed or returned delivery linked to a recent automatic choice can hold the same choice for your review for up to 30 days.

## Check results

In **Activity**, check the receipt. If delivery is uncertain, **refresh instead of sending another copy**. Drafts stay on this device. On a phone, expand **Leave feedback** to record a comment. Open the result, compare available text or static PNG/JPEG previews and check the version. If a preview is missing or stale, return to the source. An unanswered question isn’t a delivery. Feedback doesn’t start edits or publish anything.

Older versions let you add ongoing checks from a project. They no longer have a separate view; to keep an old record from blocking a project move or removal, open the project settings and unlink it under **Legacy conversation links**.

## Choose models and try changes

The computer default is used out of the box; you don’t need to choose a coordinator or per-phase models, and there is no visible advanced settings panel. Council selects only among models permitted by existing permissions and available results. Explicit fixed choices and custom model rules remain only as compatibility with older configurations. Existing conversations don’t change models.

The records and controls below are for inspection when needed (legacy hosts with custom settings can still manage them):

- **Observe** records outcomes. Model profiles show attempts, your acceptances, rework, failures and known costs by phase. Missing charges aren’t zero. With Automatic and **Managed** together, strong local evidence can change the fallback between eligible models for similar new delegated work. This is not a quality ranking.
- **Suggest improvements** can propose a handoff checklist, checking evidence or skipping repeated planning. If you adopt one, new trials alternate the suggestion and unchanged instructions in that project and phase. They stop after six assignments or 30 days, or earlier on rework, failure or interruption. Withdraw at any time. Incomplete comparisons can stay inconclusive.
- **Model trials** are separate. Shadow comparison does not run the alternative. Starting a trial doesn’t authorize paid assignments or automatic promotion. The host needs separate permission and independent evidence.

If controls are missing, check sign-in, the selected computer, pairing and both app versions. If sending is blocked, read the notice or check the source conversation. Changing computers, taking control or disabling Council doesn’t undo work already started. Council uses the app’s theme and typeface throughout: actions, selection and links follow the active theme accent, while success, warnings and errors keep distinct status colors.
