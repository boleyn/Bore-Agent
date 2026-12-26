use super::*;
type Rows = HashMap<String, Value>;
type Chats = HashMap<(String, String), String>;

pub(super) async fn preferences(s: &AppState, owner: &str) -> Result<Rows, Error> {
    let mut prefs = HashMap::new();
    let mut cursor = col(s, SETTINGS).find(doc! {"owner":owner}).await?;
    let prefix = format!("{owner}/");
    while let Some(doc) = cursor.try_next().await? {
        if let Some(key) = doc
            .get_str("_id")
            .ok()
            .and_then(|s| s.strip_prefix(&prefix))
        {
            prefs.insert(key.into(), json!(doc));
        }
    }
    Ok(prefs)
}

fn merge(mut row: Value, prefs: &Rows) -> Option<Value> {
    if let Some(pref) = prefs.get(string(&row, "id")) {
        if pref["purged"] == true {
            return None;
        }
        if row["shareId"].is_null() && pref["siteSlug"].is_string() {
            row["siteSlug"] = pref["siteSlug"].clone();
        }
        if row["sharedPage"] == true && pref["name"].is_string() {
            row["localPageName"] = pref["name"].clone();
        }
        copy_fields(&mut row, pref, &["openedAt", "folderId"]);
        for k in ["deletedAt", "name", "favorite", "pinned", "deleted"] {
            if !pref[k].is_null() {
                row[k] = pref[k].clone();
            }
        }
    }
    Some(row)
}

struct Source<'a> {
    token: &'a str,
    chat: &'a str,
    project: &'a str,
    title: &'a str,
    time: &'a str,
}

impl Source<'_> {
    fn add(
        &self,
        rows: &mut Rows,
        path: &str,
        label: &str,
        generated: bool,
        version: &Value,
        size: &Value,
    ) {
        if path.is_empty() {
            return;
        }
        let kind = if generated { "生成" } else { "上传" };
        let key = digest(json!([self.token, self.chat, kind, path, version]));
        let fallback = path
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(path);
        let row=rows.entry(key.clone()).or_insert_with(||{
            let mut row=json!({"id":key,"kind":kind,"path":path,"name":fallback,"token":self.token,"project":self.project,
                "chatId":self.chat,"conversation":self.title,"time":self.time,"firstSeenAt":self.time});
            if version.is_string(){row["version"]=version.clone();}
            row
        });
        let newest = self.time >= string(row, "time");
        if newest {
            row["time"] = json!(self.time);
        }
        if self.time < string(row, "firstSeenAt") {
            row["firstSeenAt"] = json!(self.time);
        }
        if !label.trim().is_empty() && (newest || row["name"] == fallback) {
            row["name"] = json!(label);
        }
        if size.is_number() && (newest || row["size"].is_null()) {
            row["size"] = size.clone();
        }
    }
    fn collect(&self, rows: &mut Rows, v: &Value, project: bool) {
        let m = &v["additional_kwargs"];
        if project {
            let sizes: HashMap<_, _> = m["workspaceArtifactSizes"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|item| (string(item, "path"), &item["size"]))
                .collect();
            for path in m["workspaceArtifactPaths"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                self.add(
                    rows,
                    path,
                    "",
                    true,
                    &m["workspaceArtifactVersion"],
                    sizes.get(path).copied().unwrap_or(&Value::Null),
                );
            }
        }
        let mut references = HashSet::new();
        let mut uploads = vec![];
        for f in v["artifact"]["files"].as_array().into_iter().flatten() {
            let path = string(f, "storagePath");
            if !string(f, "libraryItemId").is_empty() {
                references.insert(path.trim_start_matches('/'));
            } else {
                uploads.push((path, f));
            }
        }
        for block in [&v["content"], &v["message"]["content"]]
            .into_iter()
            .filter_map(Value::as_array)
            .flatten()
            .filter(|b| b["type"] == "attachment")
        {
            let path = string(block, "storage_path");
            let source = string(block, "source_storage_path");
            if !string(block, "library_item_id").is_empty() {
                references.insert(path.trim_start_matches('/'));
                references.insert(source.trim_start_matches('/'));
            } else {
                uploads.push((if source.is_empty() { path } else { source }, block));
            }
        }
        for (path, f) in uploads {
            let clean = path.strip_prefix('/').unwrap_or(path);
            if clean.starts_with("chat_uploads/") && !references.contains(clean) {
                self.add(
                    rows,
                    path,
                    string(f, "name"),
                    false,
                    &Value::Null,
                    &f["size"],
                );
            }
        }
    }
}

async fn shared(s: &AppState, uid: &str, rows: &mut Rows) -> Result<(), Error> {
    let mut spaces_cursor=col(s,PAGES).find(doc!{"kind":"资料空间","members.userId":uid,"deleted":{"$ne":true},"purging":{"$ne":true}})
        .projection(doc!{"name":1,"time":1,"sharedBy":1,"appearance":1,"members":{"$elemMatch":{"userId":uid}}}).await?;
    while let Some(d) = spaces_cursor.try_next().await? {
        let share = id(&d)?;
        let key = spaces::shared_key(&share);
        let v = json!(d);
        let mut row = json!({"id":key,"shareId":share,"kind":"资料空间","name":v["name"],"path":"","token":"",
            "project":string(&v,"sharedBy"),"chatId":"","conversation":"","time":string(&v,"time"),"permission":"可查看"});
        copy_fields(&mut row, &v, &["appearance"]);
        copy_fields(&mut row, &v["members"][0], &["invitedAt"]);
        rows.insert(key, row);
    }
    let mut received=col(s,"artifact_shares").find(doc!{"members.userId":uid})
        .projection(doc!{"filename":1,"projectToken":1,"ownerId":1,"ownerName":1,"libraryItemId":1,"livePage":1,
            "fileOrigin":1,"members":{"$elemMatch":{"userId":uid}}}).await?;
    while let Some(d) = received.try_next().await? {
        let v = json!(d);
        let key = string(&v, "_id");
        let owner = string(&v, "ownerId");
        if key.is_empty() || owner.is_empty() {
            continue;
        }
        let page = if let Some(item) = v["libraryItemId"].as_str() {
            let Ok(oid) = object(item) else { continue };
            let Some(d)=col(s,PAGES).find_one(doc!{"owner":owner,"_id":oid,"deleted":{"$ne":true},"purging":{"$ne":true}})
                .projection(doc!{"name":1,"time":1,"body":1,"originalName":1,"kind":1,"fromTemplate":1,"sourceChat":1}).await?else{continue};
            json!(d)
        } else {
            let filter = doc! {"userId":owner,"token":string(&v,"projectToken")};
            if col(s, "projects")
                .find_one(filter.clone())
                .projection(doc! {"_id":1})
                .await?
                .is_none()
                && (v["fileOrigin"] != "上传"
                    || col(s, "skills")
                        .find_one(filter)
                        .projection(doc! {"_id":1})
                        .await?
                        .is_none())
            {
                continue;
            }
            Value::Null
        };
        let live = v["livePage"] == true && !page.is_null();
        let member = &v["members"][0];
        let edit = live && member["canEdit"] == true;
        let name = if live {
            string(&page, "name")
        } else {
            string(&v, "filename")
        };
        let filename = if live {
            files::markdown(name)
        } else {
            name.to_owned()
        };
        let mut row = json!({"id":key,"shareId":key,"kind":"上传","name":name,"path":files::preview(&filename,string(&page,"originalName")),
            "permission":if edit{"可编辑"}else{"可查看"},"time":string(member,"invitedAt"),"token":"","chatId":"",
            "project":string(&v,"ownerName"),"conversation":""});
        copy_fields(&mut row, &v, &["fileOrigin"]);
        if !page["sourceChat"].is_null() || page["fromTemplate"] == true {
            row["fileOrigin"] = json!("生成")
        } else if page["kind"] == "上传" {
            row["fileOrigin"] = json!("上传")
        }
        if live {
            row["sharedPage"] = json!(true);
            row["sharedPageUpdatedAt"] = page["time"].clone();
            row["pageExcerpt"] = json!(pages::excerpt(string(&page, "body")));
            if edit {
                row["editablePageId"] = v["libraryItemId"].clone();
            }
        }
        rows.insert(key.into(), row);
    }
    Ok(())
}

pub(super) async fn list(s: &AppState, owner: &str, creator: &str) -> Result<Vec<Value>, Error> {
    let mut names = HashMap::new();
    let mut projects = HashSet::new();
    for kind in ["projects", "skills"] {
        let mut cursor = col(s, kind)
            .find(doc! {"userId":owner})
            .projection(doc! {"token":1,"name":1})
            .await?;
        while let Some(d) = cursor.try_next().await? {
            if let Ok(token) = d.get_str("token") {
                if kind == "projects" {
                    projects.insert(token.to_owned());
                }
                names
                    .entry(token.to_owned())
                    .or_insert_with(|| d.get_str("name").unwrap_or_default().to_owned());
            }
        }
    }
    let mut filter = doc! {"token":{"$in":names.keys().collect::<Vec<_>>()}};
    let mut cursor = col(s, "conversations")
        .find(filter.clone())
        .projection(doc! {"token":1,"chatId":1,"deleteTime":1,"title":1,"customTitle":1})
        .await?;
    let mut chats = Chats::new();
    while let Some(d) = cursor.try_next().await? {
        let (Ok(token), Ok(chat)) = (d.get_str("token"), d.get_str("chatId")) else {
            continue;
        };
        let t = if d.get("deleteTime").is_some_and(|t| t != &Bson::Null) {
            ""
        } else {
            ["customTitle", "title"]
                .iter()
                .filter_map(|k| d.get_str(k).ok())
                .find(|t| !t.is_empty())
                .unwrap_or("未命名会话")
        };
        chats.insert((token.to_owned(), chat.to_owned()), t.to_owned());
    }
    filter.insert(
        "$or",
        vec![
            doc! {"additional_kwargs.workspaceArtifactPaths.0":{"$exists":true}},
            doc! {"artifact.files.0":{"$exists":true}},
            doc! {"content.type":"attachment"},
            doc! {"message.content.type":"attachment"},
        ],
    );
    let mut projection = doc! {"token":1,"chatId":1,"time":1,"additional_kwargs.workspaceArtifactPaths":1,
    "additional_kwargs.workspaceArtifactVersion":1,"additional_kwargs.workspaceArtifactSizes":1,
    "artifact.files.storagePath":1,"artifact.files.name":1,"artifact.files.size":1,"artifact.files.libraryItemId":1};
    for prefix in ["content", "message.content"] {
        for k in [
            "name",
            "type",
            "storage_path",
            "source_storage_path",
            "size",
            "library_item_id",
        ] {
            projection.insert(format!("{prefix}.{k}"), 1);
        }
    }
    let mut messages = col(s, "conversation_items")
        .find(filter)
        .projection(projection)
        .await?;
    let mut rows = Rows::new();
    while let Some(d) = messages.try_next().await? {
        let (Ok(token), Ok(chat)) = (d.get_str("token"), d.get_str("chatId")) else {
            continue;
        };
        let Some(title) = chats.get(&(token.to_owned(), chat.to_owned())) else {
            continue;
        };
        let source = Source {
            token,
            chat,
            title,
            project: names.get(token).map(String::as_str).unwrap_or_default(),
            time: &instant(&d, "time"),
        };
        source.collect(&mut rows, &json!(d), projects.contains(token));
    }
    let mut pages=col(s,PAGES).find(doc!{"owner":owner}).projection(doc!{"name":1,"time":1,"createdAt":1,"size":1,"appearance":1,
        "kind":1,"originalName":1,"folderId":1,"deletedAt":1,"pinned":1,"favorite":1,"deleted":1,"fromTemplate":1,
        "reference":1,"sourceChat":1,"pageExcerpt":{"$substrCP":[{"$ifNull":["$body",""]},0,360]}}).await?;
    while let Some(d) = pages.try_next().await? {
        let key = id(&d)?;
        let v = json!(d);
        let kind = v["kind"].as_str().unwrap_or("页面");
        let source = &v["sourceChat"];
        let token = string(source, "token");
        let chat = string(source, "chatId");
        let mut item = json!({"id":key,"kind":kind,"name":v["name"],"time":v["time"],"permission":"所有者","token":"",
            "project":"","chatId":"","conversation":"","directUpload":kind=="上传","path":v["originalName"].as_str().unwrap_or(&key)});
        if !source.is_null() {
            item["fileOrigin"] = json!("生成")
        }
        if let Some(t) = chats.get(&(token.to_owned(), chat.to_owned())) {
            item["token"] = json!(token);
            item["project"] = json!(names.get(token));
            item["chatId"] = json!(chat);
            item["conversation"] = json!(t);
        }
        if kind == "页面" {
            item["pageExcerpt"] = v["pageExcerpt"].clone();
        }
        if kind == "上传" {
            item["createdAt"] = json!(instant(&d, "createdAt"));
            item["createdBy"] = json!(creator);
        }
        copy_fields(
            &mut item,
            &v,
            &[
                "folderId",
                "fromTemplate",
                "appearance",
                "reference",
                "size",
                "favorite",
                "pinned",
                "deletedAt",
                "deleted",
            ],
        );
        rows.insert(key, item);
    }
    shared(s, owner, &mut rows).await?;
    for site in sites::list(s, owner).await? {
        let key = string(&site, "libraryId");
        let shared = site["shared"] == true;
        let mut row = json!({"id":key,"siteId":site["id"],"kind":"站点","name":site["name"],"path":"","token":"",
            "project":string(&site,"ownerName"),"chatId":"","conversation":"","time":site["publishedAt"],
            "permission":if shared{"可查看"}else{"所有者"}});
        if shared {
            row["shareId"] = site["id"].clone();
        }
        if !site["slug"].is_null() {
            row["siteSlug"] = site["slug"].clone();
        }
        rows.insert(key.into(), row);
    }
    let mut restores=col(s,RESTORES).find(doc!{"owner":owner,"pending":{"$ne":true},"token":{"$in":projects.into_iter().collect::<Vec<_>>()}})
        .projection(doc!{"owner":0,"_id":0,"pending":0}).await?;
    while let Some(d) = restores.try_next().await? {
        let (Ok(token), Ok(chat), Ok(key)) =
            (d.get_str("token"), d.get_str("chatId"), d.get_str("id"))
        else {
            continue;
        };
        let Some(title) = chats.get(&(token.to_owned(), chat.to_owned())) else {
            continue;
        };
        let mut row = json!(d);
        row["project"] = json!(names.get(token));
        row["conversation"] = json!(title);
        rows.insert(key.into(), row);
    }
    let prefs = preferences(s, owner).await?;
    let mut list = rows
        .into_values()
        .filter_map(|item| merge(item, &prefs))
        .collect::<Vec<_>>();
    list.sort_by(|a, b| {
        string(b, "time")
            .cmp(string(a, "time"))
            .then_with(|| string(a, "id").cmp(string(b, "id")))
    });
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ids_and_duplicate_references_match_the_existing_library() {
        let mut rows = Rows::new();
        let source = Source {
            token: "p",
            chat: "c",
            project: "project",
            title: "chat",
            time: "2024-02-01",
        };
        source.collect(&mut rows,&json!({
            "additional_kwargs":{"workspaceArtifactPaths":["/report.md"]},
            "content":[{"type":"attachment","storage_path":"chat_uploads/reused","library_item_id":"x"}],
            "artifact":{"files":[{"storagePath":"/chat_uploads/reused"},{"storagePath":"/chat_uploads/upload","name":"title"}]}
        }),true);
        assert_eq!(rows.len(), 2);
        let key = "060872013cfe4b006a1390649aba5945e3a2822c307abf587411784930d8fdc5";
        let older = Source {
            time: "2024-01-01",
            ..source
        };
        older.collect(&mut rows,&json!({"additional_kwargs":{"workspaceArtifactPaths":["/report.md"],"workspaceArtifactSizes":[{"path":"/report.md","size":8}]}}),true);
        assert_eq!(rows[key]["size"], 8);
        assert_eq!(rows[key]["firstSeenAt"], "2024-01-01");
        assert_eq!(rows[key]["time"], "2024-02-01");
        assert_eq!(
            sites::key("p"),
            "3f14ace2283ebcf8ad701254eb698fffc42abb8fc7f51752e3fcd3909b46b542"
        );
        assert_eq!(
            spaces::shared_key("abc"),
            "a8579286578658f76e255237372a48b11544eab51ecd0e7b1fd6a842d1230e34"
        );
    }
    #[test]
    fn local_preferences_do_not_replace_an_invited_site_slug() {
        let prefs = HashMap::from([
            (
                "site".to_owned(),
                json!({"siteSlug":"other","name":"local","pinned":true}),
            ),
            ("deleted".to_owned(), json!({"purged":true})),
        ]);
        let site = merge(
            json!({"id":"site","shareId":"share","siteSlug":"original"}),
            &prefs,
        )
        .unwrap();
        assert_eq!(site["name"], "local");
        assert_eq!(site["siteSlug"], "original");
        assert!(merge(json!({"id":"deleted"}), &prefs).is_none());
    }
}
