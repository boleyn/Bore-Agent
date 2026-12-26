use super::*;
use axum::http::{HeaderMap, header::CONTENT_TYPE};
use mongodb::{
    IndexModel,
    bson::{self, Bson, oid::ObjectId},
};
use tokio::sync::OnceCell;

const PAGE_SIZE: usize = 25;

#[derive(Deserialize)]
struct Row {
    #[serde(rename = "_id")]
    id: ObjectId,
    data: Value,
}

#[derive(Deserialize)]
pub(super) struct TableQuery {
    table: Option<String>,
    after: Option<String>,
    id: Option<String>,
}

async fn collection(site: &Site) -> Result<Collection<Document>, Error> {
    static INDEX: OnceCell<()> = OnceCell::const_new();
    let rows = site.collection("site_database_rows");
    INDEX
        .get_or_try_init(|| async {
            rows.create_index(
                IndexModel::builder()
                    .keys(doc! {"owner":1,"projectToken":1,"table":1,"_id":1})
                    .build(),
            )
            .await
            .map(|_| ())
        })
        .await?;
    Ok(rows)
}

pub(super) async fn list(site: Site, Query(q): Query<TableQuery>) -> Result<Json<Value>, Error> {
    let rows = collection(&site).await?;
    let mut filter = site.scope();
    let Some(table) = q.table else {
        let tables = rows
            .aggregate(vec![
                doc! {"$match":filter},
                doc! {"$group":{"_id":"$table","count":{"$sum":1}}},
                doc! {"$sort":{"_id":1}},
                doc! {"$project":{"_id":0,"name":"$_id","count":1}},
            ])
            .await?
            .try_collect::<Vec<_>>()
            .await?;
        return Ok(Json(json!({"tables":tables})));
    };
    if table.is_empty() {
        return Err(Error::bad("请提供表名"));
    }
    filter.insert("table", table);
    if let Some(after) = q.after {
        let cursor = ObjectId::parse_str(after).map_err(|_| Error::bad("无效的记录编号"))?;
        filter.insert("_id", doc! {"$gt":cursor});
    }
    let page = rows
        .clone_with_type::<Row>()
        .find(filter)
        .projection(doc! {"data":1})
        .sort(doc! {"_id":1})
        .limit(PAGE_SIZE as i64 + 1)
        .await?
        .try_collect::<Vec<_>>()
        .await?;
    let next = (page.len() > PAGE_SIZE).then(|| page[PAGE_SIZE - 1].id.to_hex());
    let records: Vec<_> = page
        .into_iter()
        .take(PAGE_SIZE)
        .map(|row| json!({"id":row.id.to_hex(),"data":row.data}))
        .collect();
    Ok(Json(json!({"rows":records,"next":next})))
}

pub(super) async fn put(
    site: Site,
    Query(q): Query<TableQuery>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<(StatusCode, Json<Value>), Error> {
    let media = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(';').next());
    if media != Some("application/json") {
        return Err(Error::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "请使用 application/json",
        ));
    }
    let invalid = || Error::bad("请提供表名、有效的记录编号和 JSON 对象。");
    let table = q
        .table
        .filter(|s| !s.trim().is_empty() && s.encode_utf16().count() <= 128)
        .ok_or_else(invalid)?;
    let id = q.id.ok_or_else(invalid)?;
    let key = ObjectId::parse_str(&id).map_err(|_| invalid())?;
    if !body.is_object() {
        return Err(invalid());
    }
    let mut filter = site.scope();
    filter.insert("table", table);
    filter.insert("_id", key);
    let result = collection(&site)
        .await?
        .update_one(filter, doc! {"$set":{"data":record(body)?}})
        .upsert(true)
        .await
        .map_err(|e| write_error(e, "记录编号已被占用。"))?;
    let status = if result.upserted_id.is_some() {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(json!({"id":id}))))
}

// Site records are ordinary JSON. Keep keys such as "$oid" literal instead of
// letting Extended JSON reinterpret nested objects as BSON scalar types.
fn record(value: Value) -> Result<Bson, Error> {
    match value {
        Value::Object(fields) => {
            let mut doc = Document::new();
            for (key, value) in fields {
                if key.contains('\0') {
                    return Err(Error::bad("字段名不能包含空字符"));
                }
                doc.insert(key, record(value)?);
            }
            Ok(Bson::Document(doc))
        }
        Value::Array(list) => Ok(Bson::Array(
            list.into_iter().map(record).collect::<Result<_, _>>()?,
        )),
        v => bson::to_bson(&v).map_err(|_| Error::bad("无效的记录值")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_objects_are_not_interpreted_as_extended_json() {
        let data = json!({"literal":[{"$oid":"not an id"},{"$date":"today"}]});
        let row = doc! {"_id":ObjectId::new(),"data":record(data.clone()).unwrap()};
        let bytes = bson::to_vec(&row).unwrap();
        assert_eq!(bson::from_slice::<Row>(&bytes).unwrap().data, data);
        assert!(record(json!({"a\0b":true})).is_err());
    }
}
