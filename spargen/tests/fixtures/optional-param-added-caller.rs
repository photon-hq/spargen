//! Calls written against `optional-param-added-v1.yaml`. The test compiles this file against the
//! client generated from that contract and, unchanged, against the one from `-v2.yaml`.

pub async fn call(client: &widgets::Client) -> Result<(), Box<dyn std::error::Error>> {
    let body = widgets::types::Widget {
        name: "gear".to_owned(),
    };

    let listed = client
        .list_widgets(Some(widgets::ListWidgetsParams::default().limit(10)))
        .await?;
    let _: Vec<widgets::types::Widget> = listed.into_inner();
    client.list_widgets(None).await?;

    let created = client.create_widget(None, &body).await?;
    let headers = widgets::CreateWidgetStatus201Headers::from_response(&created)?;
    let _: String = headers.location;

    let widget = client.get_widget("w-1".to_owned(), None).await?;
    let _: widgets::types::Widget = widget.into_inner();

    let path = widgets::GetPartPath {
        widget_id: "w-1".to_owned(),
        part_id: "p-1".to_owned(),
    };
    client.get_part(path, None).await?;

    let [color, shape, size, owner, region, tenant] = ["red", "round", "s", "ada", "eu", "t-1"]
        .map(str::to_owned);
    client
        .search_widgets(color, shape, size, owner, region, tenant, None)
        .await?;
    Ok(())
}
